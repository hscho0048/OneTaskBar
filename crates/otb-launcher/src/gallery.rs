//! The widget gallery (`WidgetGallery.cpp`, C# DesktopWidgetGallery): a 540 x 680 glass sheet in the middle of the
//! screen with "바탕화면 위젯" and "완료", the monitor (with more than one), a search box, the categories, and every
//! widget size as a key with its live tile (in its own colour under the Fluid glass) over its name, three to a row,
//! under its category's heading. A press asks the owner to add that widget; the sheet stays open. Its tiles and their
//! pictures go when the sheet's surfaces are let go.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use otb_core::{Point, Rect};
use otb_desktop::scheme::TileScheme;
use otb_desktop::tiles::WidgetTile;
use otb_widgets::TextField;
use otb_widgets::text::TextAlign;
use windows::Win32::Foundation::{HWND, POINT};
use windows::core::Result as WinResult;

use crate::panel::{Painter, PanelContent, Placing, now_ms};

const WIDTH: f32 = 540.0;
const HEIGHT: f32 = 680.0;
const MARGIN: f32 = 22.0;
const KEY: f32 = 128.0;
const GAP: f32 = 6.0;
const COLUMN: f32 = (WIDTH - MARGIN * 2.0) / 3.0;
pub const RADIUS: f32 = 28.0;

const DONE: i32 = 1;
const SCREEN: i32 = 2;
const FIELD: i32 = 3;
/// The categories' chips (10 is "전체").
const CHIP: i32 = 10;
/// The widget keys, by choice.
const CHOICE: i32 = 1000;

fn done_rect() -> Rect {
    Rect::from_ltrb(WIDTH - MARGIN - 66.0, 22.0, WIDTH - MARGIN, 56.0)
}

fn screen_rect() -> Rect {
    Rect::from_ltrb(MARGIN, 74.0, WIDTH - MARGIN, 112.0)
}

/// The search box and the list's top move down when the monitor key shows.
fn search_rect(monitors: bool) -> Rect {
    let top = if monitors { 124.0 } else { 74.0 };
    Rect::from_ltrb(MARGIN, top, WIDTH - MARGIN, top + 40.0)
}

fn list_rect(monitors: bool) -> Rect {
    Rect::from_ltrb(MARGIN, search_rect(monitors).bottom + 10.0 + 40.0, WIDTH - MARGIN, HEIGHT - 62.0)
}

/// A widget size the gallery offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub family: &'static str,
    pub span: &'static str,
    pub title: String,
    pub category: usize,
}

/// By category, in the catalog's order within each.
fn choices() -> Vec<Choice> {
    let mut out = Vec::new();
    for category in 0..otb_desktop::catalog::CATEGORIES.len() {
        for kind in otb_desktop::catalog::KINDS.iter().filter(|k| k.category == category) {
            for span in kind.spans {
                out.push(Choice { family: kind.key, span, title: format!("{} {}", otb_i18n::t(kind.title), span.replacen('x', "×", 1)), category });
            }
        }
    }
    out
}

/// What the gallery asks of the owner.
#[derive(Debug, Clone, PartialEq)]
pub enum GalleryRequest {
    /// Add `family` at `span` on monitor `screen`, near `at` (screen pixels) when the desktop menu opened it.
    Add { family: &'static str, span: &'static str, screen: usize, at: Option<POINT> },
}

pub struct Gallery {
    field: Rc<RefCell<TextField>>,
    window: isize,
    choices: Vec<Choice>,
    /// One per choice, made at the first drawing after opening; let go with the surfaces.
    tiles: Vec<WidgetTile>,
    /// -1: every category.
    category: i32,
    scroll: f32,
    screens: usize,
    screen: usize,
    anchor: Option<POINT>,
    status: String,
    /// The tiles in their own colours (Fluid glass), else the plain card of the widgets' theme.
    pub coloured: bool,
    pub dark: bool,
    requests: Vec<GalleryRequest>,
    close: bool,
    blink_at: Option<Instant>,
}

impl Gallery {
    pub fn new() -> Self {
        Self {
            field: Rc::new(RefCell::new(TextField::new(60))),
            window: 0,
            choices: choices(),
            tiles: Vec::new(),
            category: -1,
            scroll: 0.0,
            screens: 1,
            screen: 0,
            anchor: None,
            status: String::new(),
            coloured: false,
            dark: false,
            requests: Vec::new(),
            close: false,
            blink_at: None,
        }
    }

    /// Before opening: the monitors there are, the one under `anchor` (where the desktop menu opened), if any.
    pub fn prepare(&mut self, screens: usize, screen: usize, anchor: Option<POINT>) {
        (self.screens, self.screen, self.anchor) = (screens.max(1), screen, anchor);
    }

    /// The owner's answer to the last add ("… 위젯을 추가했습니다", or why not).
    pub fn set_status(&mut self, status: String) {
        self.status = status;
    }

    pub fn take_requests(&mut self) -> Vec<GalleryRequest> {
        std::mem::take(&mut self.requests)
    }

    /// The choices the search and the category leave.
    fn shown(&self) -> Vec<usize> {
        let query = self.field.borrow().shown().trim().to_lowercase();
        (0..self.choices.len())
            .filter(|&i| {
                let c = &self.choices[i];
                (self.category < 0 || c.category as i32 == self.category) && (query.is_empty() || c.title.to_lowercase().contains(&query))
            })
            .collect()
    }

    /// The list, top down: a heading (`None`) or a key (its choice), at its place without scrolling.
    fn layout(&self, list: Rect) -> Vec<(Rect, Option<usize>, usize)> {
        let mut items = Vec::new();
        let (mut y, mut column, mut last) = (list.top, 0, usize::MAX);
        let headings = self.category < 0 && self.field.borrow().shown().is_empty();
        for i in self.shown() {
            let c = &self.choices[i];
            if headings && c.category != last {
                if column > 0 {
                    y += KEY + GAP;
                }
                column = 0;
                items.push((Rect::from_ltrb(list.left, y, list.right, y + 30.0), None, c.category));
                y += 30.0;
                last = c.category;
            }
            let x = list.left + column as f32 * COLUMN;
            items.push((Rect::from_ltrb(x + 3.0, y + 3.0, x + COLUMN - 3.0, y + 3.0 + KEY), Some(i), c.category));
            column += 1;
            if column == 3 {
                column = 0;
                y += KEY + GAP;
            }
        }
        items
    }

    /// The chips: "전체" and each category, the same padding in each, filling the row.
    fn chips(&self, p: &mut Painter<'_, '_>) -> Vec<(Rect, i32, String)> {
        let top = search_rect(self.screens > 1).bottom + 10.0;
        let names: Vec<String> = std::iter::once(otb_i18n::t("전체")).chain(otb_desktop::catalog::CATEGORIES.iter().map(|c| otb_i18n::t(c))).collect();
        let widths: Vec<f32> = names.iter().map(|n| p.text_width(n, 12.0, 600) + 1.0).collect();
        let total: f32 = widths.iter().sum();
        let pad = ((WIDTH - MARGIN * 2.0 - total - 6.0 * (widths.len() - 1) as f32) / widths.len() as f32).max(6.0);
        let mut x = MARGIN;
        names
            .into_iter()
            .zip(widths)
            .enumerate()
            .map(|(i, (name, w))| {
                let chip = (Rect::from_ltrb(x, top, x + w + pad, top + 30.0), i as i32 - 1, name);
                x += w + pad + 6.0;
                chip
            })
            .collect()
    }

    /// A key's live tile: 66 high at most, 136 wide, 12 under the key's top, over its name.
    fn tile(&mut self, p: &mut Painter<'_, '_>, index: usize, key: Rect) -> WinResult<()> {
        if self.tiles.len() != self.choices.len() {
            self.tiles = self
                .choices
                .iter()
                .map(|c| {
                    let (columns, rows) = otb_desktop::catalog::span(c.span).unwrap_or((2, 2));
                    let mut tile = WidgetTile::new(c.family, columns, rows);
                    tile.preview = true;
                    tile
                })
                .collect();
        }
        let tile = &mut self.tiles[index];
        let fit = (66.0 / tile.height()).min((136.0f32).min(key.width() - 12.0) / tile.width());
        let (w, h) = (tile.width() * fit, tile.height() * fit);
        let (x, y) = ((key.left + key.right - w) / 2.0, key.top + 12.0 + (66.0 - h) / 2.0);
        let radius = if tile.pill() { tile.width().min(tile.height()) / 2.0 } else { 28.0 } * fit;
        let card = Rect::from_ltrb(x, y, x + w, y + h);
        let kind = self.coloured.then(|| otb_desktop::catalog::find(self.choices[index].family)).flatten();
        let scheme = if kind.is_some() { TileScheme::coloured() } else { TileScheme::plain(self.dark) };
        match kind {
            Some(k) => otb_desktop::card::gradient_card(&mut p.dc, card, radius, k.top, k.bottom)?,
            None => p.fill(card, radius, scheme.surface)?,
        }
        // SAFETY: a plain clock read.
        let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let (dc, write, formats, glyphs) = p.parts();
        let mut spots = Vec::new();
        let mut tp = otb_desktop::tile_paint::TilePainter { dc, write, formats, glyphs, spots: &mut spots };
        // Clipped to the card's G2 shape (the 2 x 2 player's and the dual clock's fills would poke out of its corners).
        tp.shaped(card, radius, |tp| tp.placed(x, y, fit, |tp| tile.draw(tp, &scheme, &now)))?;
        let ink = p.ink();
        p.paragraph(&self.choices[index].title, 12.0, 400, TextAlign::Center, Rect::from_ltrb(key.left + 4.0, key.top + 85.0, key.right - 4.0, key.bottom - 4.0), ink)
    }
}

impl Default for Gallery {
    fn default() -> Self {
        Self::new()
    }
}

impl PanelContent for Gallery {
    fn bind(&mut self, window: HWND) {
        self.window = window.0 as isize;
    }

    fn text_field(&self) -> Option<Rc<RefCell<TextField>>> {
        Some(Rc::clone(&self.field))
    }

    fn text_changed(&mut self) {
        self.scroll = 0.0;
    }

    fn load(&mut self) {
        let window = HWND(self.window as *mut _);
        self.field.borrow_mut().clear(now_ms());
        otb_widgets::text_field_host::set_focus(&mut self.field.borrow_mut(), window, false, now_ms());
        (self.scroll, self.category, self.close) = (0.0, -1, false);
        self.status.clear();
    }

    fn left(&mut self) {
        otb_widgets::text_field_host::set_focus(&mut self.field.borrow_mut(), HWND(self.window as *mut _), false, now_ms());
        self.blink_at = None;
    }

    fn released(&mut self) {
        // The live tiles (and the pictures they made) go with the surfaces.
        self.tiles = Vec::new();
    }

    fn preferred(&self) -> (f32, f32) {
        (WIDTH, HEIGHT)
    }

    /// In the middle of the work area.
    fn position(&self, size: (f32, f32), at: &Placing) -> Point {
        Point::new(at.work.left + (at.work.width() - size.0) / 2.0, at.work.top + (at.work.height() - size.1) / 2.0)
    }

    fn due(&self) -> Option<Instant> {
        self.blink_at
    }

    fn time_changed(&mut self) -> bool {
        if self.blink_at.is_some_and(|t| Instant::now() >= t) {
            self.blink_at = Some(Instant::now() + Duration::from_millis(u64::from(TextField::blink_milliseconds())));
        }
        true
    }

    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let monitors = self.screens > 1;
        let (ink, muted) = (p.ink(), p.muted());
        let wash = |a: f32| otb_core::Color::new(1.0, 1.0, 1.0, a);
        p.label(&otb_i18n::t("바탕화면 위젯"), 23.0, 600, TextAlign::Leading, Rect::from_ltrb(MARGIN, 22.0, done_rect().left - 8.0, 56.0), ink)?;
        p.press(DONE, done_rect(), |p| {
            p.fill(done_rect(), 17.0, wash(0.14))?;
            p.label(&otb_i18n::t("완료"), 13.0, 600, TextAlign::Center, done_rect(), ink)
        })?;
        if monitors {
            let label = format!("{} {}{}{}", otb_i18n::t("디스플레이"), self.screen + 1, if self.screen == 0 { otb_i18n::t(" · 기본") } else { String::new() }, if self.anchor.is_some() { "" } else { "  ›" });
            p.press(SCREEN, screen_rect(), |p| {
                p.fill(screen_rect(), 19.0, wash(0.10))?;
                let r = screen_rect();
                p.label(&label, 14.0, 400, TextAlign::Leading, Rect::from_ltrb(r.left + 16.0, r.top, r.right - 12.0, r.bottom), ink)
            })?;
        }
        let search = search_rect(monitors);
        p.fill(search, 20.0, wash(0.12))?;
        let field = Rc::clone(&self.field);
        p.text_field(&mut field.borrow_mut(), Rect::from_ltrb(search.left + 16.0, search.top + 10.0, search.right - 14.0, search.bottom - 10.0), 14.0, ink, &otb_i18n::t("위젯 검색"), muted)?;
        p.spot(FIELD, search);
        for (chip, which, name) in self.chips(p) {
            let on = which == self.category;
            p.press(CHIP + which + 1, chip, |p| {
                p.fill(chip, 15.0, if on { ink } else { wash(0.10) })?;
                p.label(&name, 12.0, 600, TextAlign::Center, chip, if on { otb_core::Color::new(0.0, 0.0, 0.0, 0.85) } else { ink })
            })?;
        }
        let list = list_rect(monitors);
        let items = self.layout(list);
        let extent = items.last().map_or(0.0, |(r, ..)| r.bottom - list.top + GAP);
        self.scroll = self.scroll.clamp(0.0, (extent - list.height()).max(0.0));
        let scroll = self.scroll;
        let most = (extent - list.height()).max(0.0);
        p.scrolled(list, (scroll > 0.5, scroll < most - 0.5), |p| {
            for (r, choice, category) in items {
                let key = Rect::from_ltrb(r.left, r.top - scroll, r.right, r.bottom - scroll);
                if key.bottom < list.top || key.top > list.bottom {
                    continue;
                }
                match choice {
                    None => p.label(&otb_i18n::t(otb_desktop::catalog::CATEGORIES[category]), 13.0, 600, TextAlign::Leading, Rect::from_ltrb(key.left + 8.0, key.top, key.right, key.bottom), muted)?,
                    Some(i) => p.press(CHOICE + i as i32, key, |p| {
                        p.fill(key, 22.0, wash(0.07))?;
                        self.tile(p, i, key)
                    })?,
                }
            }
            Ok(())
        })?;
        p.label(&self.status, 12.0, 400, TextAlign::Leading, Rect::from_ltrb(MARGIN, HEIGHT - 54.0, WIDTH - MARGIN, HEIGHT - 36.0), ink)?;
        p.label(
            &otb_i18n::t("위젯을 끌면 옮기고, 빈 곳에서 끌면 여러 개를 고릅니다. 우클릭하면 크기·색을 바꿉니다."),
            12.0,
            400,
            TextAlign::Leading,
            Rect::from_ltrb(MARGIN, HEIGHT - 34.0, WIDTH - MARGIN, HEIGHT - 14.0),
            muted,
        )
    }

    fn wheel(&mut self, delta: i16, _at: Point) -> bool {
        self.scroll -= f32::from(delta) / 120.0 * 80.0;
        true
    }

    fn pressed(&mut self, id: i32) {
        match id {
            DONE => self.close = true,
            FIELD => {
                otb_widgets::text_field_host::set_focus(&mut self.field.borrow_mut(), HWND(self.window as *mut _), true, now_ms());
                self.blink_at = Some(Instant::now() + Duration::from_millis(u64::from(TextField::blink_milliseconds())));
            }
            SCREEN if self.anchor.is_none() => self.screen = (self.screen + 1) % self.screens,
            c if (CHIP..CHIP + 1 + otb_desktop::catalog::CATEGORIES.len() as i32).contains(&c) => {
                self.category = c - CHIP - 1;
                self.scroll = 0.0;
            }
            c if c >= CHOICE => {
                if let Some(choice) = self.choices.get((c - CHOICE) as usize) {
                    self.requests.push(GalleryRequest::Add { family: choice.family, span: choice.span, screen: self.screen, at: self.anchor });
                }
            }
            _ => {}
        }
    }

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_and_size_is_offered_by_category() {
        let all = choices();
        let sizes: usize = otb_desktop::catalog::KINDS.iter().map(|k| k.spans.len()).sum();
        assert_eq!(all.len(), sizes);
        assert!(all.windows(2).all(|w| w[0].category <= w[1].category));
    }
}

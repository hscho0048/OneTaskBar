//! Drawing the blocks of a page (`SettingsBlocks.cpp`): each block is one child of a C# settings page, the numbers its
//! margins and sizes in DIPs. Top-level headings divide a page into cards. Presses go through the panel's buttons: each
//! drawing hands out ids from `FIRST_ID` and keeps what each one does.
//!
//! ponytail: switches flip without their spring, the desktop style cards show a plain frame for their preview, the
//! wallpaper preset shows the file names without the pictures, and the charge preview is a still battery.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use otb_core::{Color, Point, Rect};
use otb_launcher::panel::Painter;
use otb_widgets::text::TextAlign;
use windows::core::Result as WinResult;

use crate::model::{Block, Kind};

/// `AppSettingsPalette`: the window's own colours, light or dark.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub surface: Color,
    pub card: Color,
    pub stroke: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_light: Color,
    pub red: Color,
    pub off: Color,
    pub white: Color,
}

fn rgb(v: u32) -> Color {
    Color::from_rgb(v, 1.0)
}

pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            surface: rgb(0x101114),
            card: rgb(0x1C1D22),
            stroke: rgb(0x36373D),
            text: rgb(0xF6F6F8),
            muted: rgb(0xC4C4CD),
            accent: rgb(0x3478FD),
            accent_light: rgb(0x30333D),
            red: rgb(0xFF8585),
            off: rgb(0x9E9EA6),
            white: rgb(0xFFFFFF),
        }
    } else {
        Palette {
            surface: rgb(0xF3F3F6),
            card: rgb(0xFFFFFF),
            stroke: rgb(0xE2E2E6),
            text: rgb(0x161619),
            muted: rgb(0x5A5A64),
            accent: rgb(0x3478FD),
            accent_light: rgb(0xE9EDF5),
            red: rgb(0xC52E40),
            off: rgb(0x9E9EA6),
            white: rgb(0xFFFFFF),
        }
    }
}

/// "#AARRGGBB" as settings.json keeps colours.
pub fn argb(value: &str, fallback: u32) -> Color {
    match value.strip_prefix('#').filter(|v| v.len() == 8).and_then(|v| u32::from_str_radix(v, 16).ok()) {
        Some(bits) => Color::from_rgb(bits & 0xFF_FFFF, (bits >> 24) as f32 / 255.0),
        None => rgb(fallback),
    }
}

/// The first id the blocks hand out (the window's own keys stay below).
pub const FIRST_ID: i32 = 1000;
const CHIP: f32 = 31.5;

/// What a press does.
pub type Click = Rc<dyn Fn()>;

/// A slider being dragged: where its track runs and what it writes when let go.
#[derive(Clone)]
pub struct Drag {
    pub rect: Rect,
    pub x: f32,
    pub end: f32,
    pub low: i32,
    pub high: i32,
    pub step: i32,
    pub key: usize,
    pub get: Option<crate::model::Get>,
    pub set: Option<crate::model::Set>,
}

impl Drag {
    /// The value under the pointer at `at`, on the step.
    pub fn value_at(&self, at: f32) -> i32 {
        let span = (self.end - self.x - 40.0).max(1.0);
        let part = ((at - self.x - 20.0) / span).clamp(0.0, 1.0);
        let raw = self.low + (part * (self.high - self.low) as f32).round() as i32;
        let step = self.step.max(1);
        (self.low + ((raw - self.low) as f32 / step as f32).round() as i32 * step).clamp(self.low, self.high)
    }
}

/// A text box a block owns: its words while it does not have the keyboard, and what Enter (or leaving it) does.
#[derive(Clone)]
pub struct Field {
    pub text: String,
    pub masked: bool,
    pub commit: Option<crate::model::Submit>,
    pub commit_on_leave: bool,
    pub rect: Rect,
}

/// The open drop-down: the box it hangs from, its choices, the chosen one, what a pick does.
#[derive(Clone)]
pub struct Combo {
    pub key: usize,
    pub rect: Rect,
    pub options: Vec<String>,
    pub selected: i32,
    pub pick: Rc<dyn Fn(i32)>,
    pub scroll: f32,
}

/// What a page keeps between drawings.
#[derive(Default)]
pub struct ViewState {
    pub expanded: HashSet<usize>,
    pub fields: HashMap<usize, Field>,
    /// The field that has the keyboard (its words live in the window's one editor meanwhile).
    pub focused: Option<usize>,
    /// The slider being dragged and the value under the pointer.
    pub slider: Option<(usize, i32)>,
    pub combo: Option<Combo>,
    /// When "충전 효과 미리 보기" was pressed (the preview runs 3.85 s).
    pub charge_started: Option<std::time::Instant>,
}

impl ViewState {
    /// The charge preview is still moving (the window keeps drawing).
    pub fn charging(&self) -> bool {
        self.charge_started.is_some_and(|t| t.elapsed().as_secs_f64() < 3.9)
    }
}

/// What one drawing hands out: the press ids' actions, the sliders and the fields' boxes.
#[derive(Default)]
pub struct Spots {
    pub clicks: Vec<Click>,
    pub drags: Vec<Drag>,
    pub fields: Vec<(Rect, usize)>,
}

impl Spots {
    pub fn click(&self, id: i32) -> Option<Click> {
        self.clicks.get((id - FIRST_ID) as usize).cloned()
    }
}

fn key(block: &Block) -> usize {
    std::ptr::from_ref(block) as usize
}

/// Draws (or, with `draw` off, only measures) the blocks of a page.
pub struct BlockPainter<'s, 'p, 'a, 'b> {
    pub p: &'p mut Painter<'a, 'b>,
    pub palette: Palette,
    pub state: Rc<std::cell::RefCell<ViewState>>,
    pub spots: &'s mut Spots,
    pub draw: bool,
    /// The editor's words for the focused field, drawn in its place.
    pub editor: Option<&'s std::cell::RefCell<otb_widgets::TextField>>,
    /// Seconds since the page came up while its cards come in (each a little after the one before), else `None`.
    pub arrival: Option<f32>,
}

impl BlockPainter<'_, '_, '_, '_> {
    fn words(&mut self, text: &str, size: f32, weight: u32, align: TextAlign, rect: Rect, color: Color) -> WinResult<()> {
        if self.draw { self.p.label(&otb_i18n::t(text), size, weight, align, rect, color) } else { Ok(()) }
    }

    /// Wrapped words from (`x`, `y`), `width` wide: drawn when drawing; their height.
    #[allow(clippy::too_many_arguments)]
    fn paragraph(&mut self, text: &str, size: f32, x: f32, y: f32, width: f32, color: Color, weight: u32, align: TextAlign) -> WinResult<f32> {
        let text = otb_i18n::t(text);
        if text.is_empty() {
            return Ok(0.0);
        }
        let height = self.p.text_height(&text, size, weight, width.max(1.0));
        if self.draw {
            self.p.paragraph(&text, size, weight, align, Rect::from_ltrb(x, y, x + width, y + height + 2.0), color)?;
        }
        Ok(height)
    }

    fn fill(&mut self, rect: Rect, corner: f32, color: Color) -> WinResult<()> {
        if self.draw { self.p.fill(rect, corner, color) } else { Ok(()) }
    }

    fn stroke(&mut self, rect: Rect, corner: f32, width: f32, color: Color) -> WinResult<()> {
        if self.draw { self.p.outline(rect, corner, width, color) } else { Ok(()) }
    }

    /// A press target: `body` drawn with the panel's press motion, `click` kept for its id.
    pub fn button(&mut self, rect: Rect, click: Click, body: impl FnOnce(&mut Painter<'_, '_>) -> WinResult<()>) -> WinResult<()> {
        if !self.draw {
            return Ok(());
        }
        let id = FIRST_ID + self.spots.clicks.len() as i32;
        self.spots.clicks.push(click);
        self.p.press(id, rect, body)
    }

    /// A pill with a centred (or left aligned) label.
    pub fn chip(&mut self, rect: Rect, label: &str, selected: bool, click: Click, align: TextAlign) -> WinResult<()> {
        let pal = self.palette;
        let label = otb_i18n::t(label);
        self.button(rect, click, |p| {
            p.fill(rect, rect.height() / 2.0, if selected { pal.accent } else { pal.accent_light })?;
            let words = if align == TextAlign::Center { rect } else { Rect::from_ltrb(rect.left + 16.0, rect.top, rect.right - 12.0, rect.bottom) };
            p.label(&label, 13.0, 400, align, words, if selected { pal.white } else { pal.text })
        })
    }

    fn chip_width(&mut self, label: &str) -> f32 {
        self.p.text_width(&otb_i18n::t(label), 13.0, 400).ceil() + 32.0
    }

    /// The closed drop-down box; a press opens its list.
    pub fn combo_box(&mut self, rect: Rect, owner: usize, options: Vec<String>, selected: i32, pick: Rc<dyn Fn(i32)>) -> WinResult<()> {
        if !self.draw {
            return Ok(());
        }
        let pal = self.palette;
        let size = if rect.height() > 40.0 { 15.0 } else { 13.0 };
        let shown = usize::try_from(selected).ok().and_then(|i| options.get(i)).cloned().unwrap_or_default();
        let open = Combo { key: owner, rect, options, selected, pick, scroll: (selected.max(0) as f32 * 42.0 - 150.0).max(0.0) };
        let state = Rc::clone(&self.state);
        self.button(
            rect,
            Rc::new(move || {
                state.borrow_mut().combo = Some(open.clone());
            }),
            |p| {
                p.fill(rect, 14.0, pal.accent_light)?;
                p.outline(rect, 14.0, 1.0, pal.stroke)?;
                p.label(&otb_i18n::t(&shown), size, 400, TextAlign::Leading, Rect::from_ltrb(rect.left + 14.0, rect.top, rect.right - 38.0, rect.bottom), pal.text)?;
                p.named("chevron-down", Point::new(rect.right - 20.0, rect.top + rect.height() / 2.0), 12.0, pal.text, None)
            },
        )
    }

    /// A text box over `rect`, kept for `owner`; `value` its words when first made.
    #[allow(clippy::too_many_arguments)]
    pub fn input(&mut self, rect: Rect, owner: usize, value: String, masked: bool, ground: Color, ink: Color, commit: Option<crate::model::Submit>, commit_on_leave: bool) -> WinResult<()> {
        if !self.draw {
            return Ok(());
        }
        let (text, focused) = {
            let mut state = self.state.borrow_mut();
            let field = state.fields.entry(owner).or_insert_with(|| Field { text: value, masked, commit: None, commit_on_leave, rect });
            (field.commit, field.rect, field.commit_on_leave) = (commit, rect, commit_on_leave);
            let text = field.text.clone();
            (text, state.focused == Some(owner))
        };
        self.p.fill(rect, 12.0, ground)?;
        let inner = Rect::from_ltrb(rect.left + 12.0, rect.top + 6.0, rect.right - 12.0, rect.bottom - 6.0);
        match (focused, self.editor) {
            (true, Some(editor)) => self.p.text_field(&mut editor.borrow_mut(), inner, 13.0, ink, "", self.palette.muted)?,
            _ => {
                let shown = if masked { "•".repeat(text.chars().count()) } else { text };
                self.p.label(&shown, 13.0, 400, TextAlign::Leading, inner, ink)?;
            }
        }
        self.spots.fields.push((rect, owner));
        Ok(())
    }

    /// The blocks from `y` down between `left` and `right` (the card's inner edges), with the separators; the bottom.
    pub fn column(&mut self, blocks: &[Block], left: f32, right: f32, mut y: f32) -> WinResult<f32> {
        let (mut first, mut heading) = (true, true);
        for block in blocks.iter().filter(|b| b.shown()) {
            if !first && !heading {
                let c = self.palette.stroke;
                self.fill(Rect::from_ltrb(left + 16.0, y - 0.3, right - 16.0, y + 0.3), 0.0, c)?;
            }
            let dim = block.faded && !block.active();
            if dim && self.draw {
                let clicks = self.spots.clicks.len();
                let fields = self.spots.fields.len();
                let drags = self.spots.drags.len();
                let mut out = Ok(y);
                self.p.faded(0.45, |p| {
                    let mut inner = BlockPainter { p, palette: self.palette, state: Rc::clone(&self.state), spots: self.spots, draw: true, editor: self.editor, arrival: None };
                    out = inner.one(block, left, right, y, first);
                    Ok(())
                })?;
                y = out?;
                // A disabled control takes no pointer.
                self.spots.clicks.truncate(clicks);
                self.spots.fields.truncate(fields);
                self.spots.drags.truncate(drags);
            } else {
                y = self.one(block, left, right, y, first)?;
            }
            heading = block.kind == Kind::Heading;
            first = false;
        }
        Ok(y)
    }

    /// Top-level headings divide a page into cards; nested expanders stay a column.
    pub fn cards(&mut self, blocks: &[Block], left: f32, right: f32, mut y: f32, view: Rect) -> WinResult<f32> {
        let mut begin = 0;
        let mut card = 0usize;
        while begin < blocks.len() {
            let mut end = begin + 1;
            while end < blocks.len() && blocks[end].kind != Kind::Heading {
                end += 1;
            }
            let group = &blocks[begin..end];
            if group.iter().any(|b| b.kind != Kind::Heading && b.shown()) {
                let draw = self.draw;
                self.draw = false;
                let bottom = self.column(group, left + 4.0, right - 4.0, y + 4.0)? + 8.0;
                self.draw = draw;
                if draw && bottom > view.top && y < view.bottom {
                    let (pal, rect) = (self.palette, Rect::from_ltrb(left, y, right, bottom));
                    match self.arrival {
                        // Rising 18 DIPs and fading in.
                        Some(seconds) => {
                            let t = ((seconds - 0.045 * (card + 1) as f32) / 0.32).clamp(0.0, 1.0);
                            let k = 1.0 - (1.0 - t).powi(3);
                            let BlockPainter { p, palette, state, spots, editor, .. } = self;
                            p.moved(0.0, 18.0 * (1.0 - k), k, |p| {
                                let mut inner = BlockPainter { p, palette: *palette, state: Rc::clone(state), spots, draw: true, editor: *editor, arrival: None };
                                inner.p.fill(rect, 24.0, pal.card)?;
                                inner.column(group, left + 4.0, right - 4.0, y + 4.0).map(|_| ())
                            })?;
                        }
                        None => {
                            self.p.fill(rect, 24.0, pal.card)?;
                            self.column(group, left + 4.0, right - 4.0, y + 4.0)?;
                        }
                    }
                }
                card += 1;
                y = bottom + 16.0;
            }
            begin = end;
        }
        Ok(y)
    }

    fn one(&mut self, b: &Block, left: f32, right: f32, y: f32, first: bool) -> WinResult<f32> {
        let pal = self.palette;
        match b.kind {
            Kind::Heading => {
                let top = y + if first { 14.0 } else { 18.0 };
                self.paragraph(&b.title, 13.0, left + 17.0, top, 500.0, pal.accent, 600, TextAlign::Leading)?;
                Ok(top + 20.0)
            }
            Kind::Note => {
                let text = b.text.as_ref().map(|t| t()).unwrap_or_else(|| if b.detail.is_empty() { b.title.clone() } else { b.detail.clone() });
                let [l, t, r, bottom] = b.margin;
                let x = left + l;
                let h = self.paragraph(&text, b.size, x, y + t, right - r - x, if b.muted { pal.muted } else { pal.text }, if b.bold { 600 } else { 400 }, TextAlign::Leading)?;
                Ok(y + t + if text.is_empty() { 16.0 } else { h } + bottom)
            }
            Kind::Toggle => self.toggle(b, left, right, y),
            Kind::Choice => self.choice(b, left, right, y),
            Kind::Chips => self.chips(b, left, right, y),
            Kind::Glow => self.glow(b, left, right, y),
            Kind::Buttons => self.buttons(b, left, right, y),
            Kind::Slider => self.slider(b, left, right, y),
            Kind::Combo => self.combo(b, left, right, y),
            Kind::DesktopStyle => self.desktop_style(b, left, right, y),
            Kind::Expander => self.expander(b, left, right, y),
            Kind::Input => self.input_row(b, left, right, y),
            Kind::Power => self.power(b, left, right, y),
            Kind::Info => {
                let (x, end, cy) = (left + 15.0, right - 15.0, y + 11.0);
                let label = self.paragraph(&b.title, 14.0, x, cy, 120.0, pal.muted, 400, TextAlign::Leading)?;
                let value = self.paragraph(&b.detail, 14.0, x + 120.0, cy, end - x - 120.0, pal.text, 400, TextAlign::Leading)?;
                Ok(cy + label.max(value) + 11.0)
            }
            Kind::Charge => self.charge(b, left, right, y),
            Kind::Wallpaper => self.wallpaper(b, left, right, y),
        }
    }

    fn title_and_detail(&mut self, b: &Block, x: f32, words: f32, y: f32, pad: f32, least: f32) -> WinResult<(f32, f32)> {
        let pal = self.palette;
        let detail = if b.detail.is_empty() { 0.0 } else { self.p.text_height(&otb_i18n::t(&b.detail), 13.0, 400, words) };
        let title = self.p.text_height(&otb_i18n::t(&b.title), 15.0, 600, words);
        let content = title + if detail > 0.0 { 5.0 + detail } else { 0.0 };
        let tall = least.max(content);
        let top = y + pad + (tall - content) / 2.0;
        self.paragraph(&b.title, 15.0, x, top, words, pal.text, 600, TextAlign::Leading)?;
        if detail > 0.0 {
            self.paragraph(&b.detail, 13.0, x, top + title + 5.0, words, pal.muted, 400, TextAlign::Leading)?;
        }
        Ok((tall, top))
    }

    fn toggle(&mut self, b: &Block, left: f32, right: f32, y: f32) -> WinResult<f32> {
        let (x, end) = (left + 15.0, right - 15.0);
        let (tall, _) = self.title_and_detail(b, x, end - 58.0 - 28.0 - x, y, 13.0, 52.0)?;
        let middle = y + 13.0 + tall / 2.0;
        let on = b.value() != 0;
        let pal = self.palette;
        let (get, set) = (b.get.clone(), b.set.clone());
        let rect = Rect::from_ltrb(end - 48.0, middle - 14.0, end, middle + 14.0);
        self.button(
            rect,
            Rc::new(move || {
                if let Some(set) = &set {
                    set(i32::from(get.as_ref().is_none_or(|g| g() == 0)));
                }
            }),
            |p| {
                p.fill(Rect::from_ltrb(rect.left, middle - 13.0, rect.right, middle + 13.0), 13.0, if on { pal.accent } else { pal.off })?;
                p.circle(Point::new(rect.left + 14.0 + if on { 20.0 } else { 0.0 }, middle), 10.0, pal.white)
            },
        )?;
        Ok(y + 26.0 + tall)
    }

    fn choice(&mut self, b: &Block, left: f32, right: f32, y: f32) -> WinResult<f32> {
        let (x, end) = (left + 15.0, right - 15.0);
        let (tall, _) = self.title_and_detail(b, x, end - 218.0 - 18.0 - x, y, 15.0, 54.0)?;
        let middle = y + 15.0 + tall / 2.0;
        let pal = self.palette;
        let frame = Rect::from_ltrb(end - 218.0, middle - 22.0, end, middle + 22.0);
        self.fill(frame, 22.0, pal.accent_light)?;
        let value = b.value();
        let half = (218.0 - 4.0) / 2.0;
        for (option, label) in b.options.iter().take(2).enumerate() {
            let rect = Rect::from_ltrb(frame.left + 2.0 + option as f32 * half + 1.0, frame.top + 2.0, frame.left + 2.0 + (option + 1) as f32 * half - 1.0, frame.bottom - 2.0);
            let selected = value == option as i32;
            let (get, set) = (b.get.clone(), b.set.clone());
            let label = otb_i18n::t(label);
            self.button(
                rect,
                Rc::new(move || {
                    if let (Some(get), Some(set)) = (&get, &set)
                        && get() != option as i32
                    {
                        set(option as i32);
                    }
                }),
                |p| {
                    if selected {
                        p.fill(rect, 20.0, pal.accent)?;
                    }
                    p.label(&label, 13.0, 400, TextAlign::Center, rect, if selected { pal.white } else { pal.text })
                },
            )?;
        }
        Ok(y + 30.0 + tall)
    }

    fn chips(&mut self, b: &Block, left: f32, right: f32, y: f32) -> WinResult<f32> {
        let pal = self.palette;
        let (x, end) = (left + 15.0, right - 15.0);
        let mut cy = y + 14.0;
        cy += self.paragraph(&b.title, 15.0, x, cy, end - x, pal.text, 400, TextAlign::Leading)?;
        if !b.detail.is_empty() {
            cy += 4.0 + self.paragraph(&b.detail, 13.0, x, cy + 4.0, end - x, pal.muted, 400, TextAlign::Leading)?;
        }
        cy += 10.0;
        let value = b.value();
        let pick = |i: usize| -> Click {
            let set = b.set.clone();
            Rc::new(move || {
                if let Some(set) = &set {
                    set(i as i32);
                }
            })
        };
        if b.columns > 0 {
            // A uniform grid, 38 high with a margin of 2 around each.
            let cell = (end - x) / b.columns as f32;
            for (i, label) in b.options.iter().enumerate() {
                let (cx, top) = (x + (i % b.columns) as f32 * cell, cy + (i / b.columns) as f32 * 42.0);
                self.chip(Rect::from_ltrb(cx + 2.0, top + 2.0, cx + cell - 2.0, top + 40.0), label, value == i as i32, pick(i), TextAlign::Center)?;
            }
            cy += 42.0 * b.options.len().div_ceil(b.columns) as f32;
        } else {
            let mut cx = x;
            for (i, label) in b.options.iter().enumerate() {
                let width = self.chip_width(label);
                if cx + width > end && cx > x {
                    cx = x;
                    cy += CHIP + 8.0;
                }
                self.chip(Rect::from_ltrb(cx, cy, cx + width, cy + CHIP), label, value == i as i32, pick(i), TextAlign::Center)?;
                cx += width + 8.0;
            }
            cy += CHIP + 8.0;
        }
        if !b.extra.is_empty() {
            cy += 8.0;
            let mut cx = x + 2.0;
            for (i, label) in b.extra.iter().enumerate() {
                let width = self.chip_width(label);
                let set = b.extra_set.clone();
                self.chip(
                    Rect::from_ltrb(cx, cy, cx + width, cy + CHIP),
                    label,
                    false,
                    Rc::new(move || {
                        if let Some(set) = &set {
                            set(i as i32);
                        }
                    }),
                    TextAlign::Center,
                )?;
                cx += width + 1.0;
            }
            cy += CHIP;
        }
        Ok(cy + if b.columns > 0 || !b.extra.is_empty() { 14.0 } else { 6.0 })
    }

    fn glow(&mut self, b: &Block, left: f32, right: f32, y: f32) -> WinResult<f32> {
        let pal = self.palette;
        let (x, end) = (left + 15.0, right - 15.0);
        let (mut cx, mut cy) = (x, y + 4.0);
        let value = b.value();
        let custom = b.text.as_ref().map(|t| t()).unwrap_or_default();
        const DOTS: [u32; 5] = [0xFF8A3D, 0xFF5C9E, 0x9A6BFF, 0x3D9BFF, 0x3DD68C];
        for (i, label) in b.options.iter().enumerate() {
            let label = otb_i18n::t(label);
            let width = 12.0 + 16.0 + 8.0 + self.p.text_width(&label, 13.5, 400).ceil() + 14.0 + 2.4;
            if cx + width > end && cx > x {
                cx = x;
                cy += 40.0;
            }
            let rect = Rect::from_ltrb(cx, cy, cx + width, cy + 32.0);
            let selected = value == i as i32;
            let set = b.set.clone();
            let dot_colour = match i {
                0..=4 => Some(rgb(DOTS[i])),
                6 => Some(argb(&custom, 0xFF8A3D)),
                7 => Some(rgb(0x7FA6C8)),
                _ => None,
            };
            self.button(
                rect,
                Rc::new(move || {
                    if let Some(set) = &set {
                        set(i as i32);
                    }
                }),
                |p| {
                    p.fill(rect, 16.0, if selected { pal.accent_light } else { pal.card })?;
                    p.outline(rect, 16.0, 1.2, if selected { pal.accent } else { pal.stroke })?;
                    let dot = Point::new(rect.left + 21.2, rect.top + 16.0);
                    match dot_colour {
                        Some(c) => p.circle(dot, 8.0, c)?,
                        None => p.outline(Rect::from_ltrb(dot.x - 8.0, dot.y - 8.0, dot.x + 8.0, dot.y + 8.0), 8.0, 1.2, pal.muted)?,
                    }
                    p.label(&label, 13.5, 400, TextAlign::Leading, Rect::from_ltrb(dot.x + 16.0, rect.top, rect.right, rect.bottom), pal.text)
                },
            )?;
            cx += width + 8.0;
        }
        Ok(cy + 48.0)
    }

    fn buttons(&mut self, b: &Block, left: f32, right: f32, y: f32) -> WinResult<f32> {
        let [l, t, r, bottom] = b.margin;
        let (x, end) = (left + l, right - r);
        let mut cy = y + t;
        let press = |i: usize| -> Click {
            let set = b.set.clone();
            Rc::new(move || {
                if let Some(set) = &set {
                    set(i as i32);
                }
            })
        };
        if b.stretch {
            for (i, label) in b.options.iter().enumerate() {
                self.chip(Rect::from_ltrb(x, cy, end, cy + CHIP), label, false, press(i), if l < 15.0 { TextAlign::Leading } else { TextAlign::Center })?;
                cy += CHIP;
            }
            return Ok(cy + bottom);
        }
        let mut cx = x;
        for (i, label) in b.options.iter().enumerate() {
            let width = self.chip_width(label);
            if cx + width > end && cx > x {
                cx = x;
                cy += CHIP + 6.0;
            }
            self.chip(Rect::from_ltrb(cx, cy, cx + width, cy + CHIP), label, false, press(i), TextAlign::Center)?;
            cx += width + 1.0;
        }
        Ok(cy + CHIP + bottom)
    }

    fn slider(&mut self, b: &Block, left: f32, right: f32, y: f32) -> WinResult<f32> {
        let pal = self.palette;
        let (x, end) = (left + 15.0, right - 15.0);
        let held = self.state.borrow().slider.filter(|(k, _)| *k == key(b)).map(|(_, v)| v);
        let value = held.unwrap_or_else(|| b.value());
        self.words(&b.title, 14.0, 400, TextAlign::Leading, Rect::from_ltrb(x, y + 8.0, end - 60.0, y + 27.0), pal.text)?;
        self.words(&format!("{value}{}", b.unit), 13.0, 400, TextAlign::Trailing, Rect::from_ltrb(end - 70.0, y + 8.0, end, y + 27.0), pal.muted)?;
        let top = y + 37.0;
        let track = Rect::from_ltrb(x, top, end, top + 40.0);
        if self.draw {
            self.p.fill(track, 20.0, pal.accent_light)?;
            let ratio = if b.high > b.low { ((value - b.low) as f32 / (b.high - b.low) as f32).clamp(0.0, 1.0) } else { 0.0 };
            self.p.fill(Rect::from_ltrb(x, top, x + 40.0 + ratio * (end - x - 40.0), top + 40.0), 20.0, pal.accent)?;
            self.p.named(b.symbol, Point::new(x + 20.0, top + 20.0), 18.0, pal.white, None)?;
            self.spots.drags.push(Drag { rect: track, x, end, low: b.low, high: b.high, step: b.step, key: key(b), get: b.get.clone(), set: b.set.clone() });
        }
        Ok(top + 52.0)
    }

    fn combo(&mut self, b: &Block, left: f32, right: f32, y: f32) -> WinResult<f32> {
        let pal = self.palette;
        let (x, end) = (left + 15.0, right - 15.0);
        let mut cy = y;
        let group = !b.title.is_empty();
        // A picker with its own title sits 14 from the rows around it; a bare one follows its title row.
        if group {
            cy += 14.0;
            cy += self.paragraph(&b.title, if b.size >= 15.0 { 15.0 } else { 13.0 }, x, cy, end - x, pal.text, 400, TextAlign::Leading)?;
            cy += 10.0;
        }
        let height = if group && b.size >= 15.0 { 44.0 } else { 38.0 };
        let set = b.set.clone();
        let pick: Rc<dyn Fn(i32)> = Rc::new(move |i| {
            if let Some(set) = &set {
                set(i);
            }
        });
        let options = b.options.iter().map(|o| otb_i18n::t(o)).collect();
        self.combo_box(Rect::from_ltrb(x, cy, end, cy + height), key(b), options, b.value(), pick)?;
        cy += height;
        if !b.detail.is_empty() {
            cy += 8.0 + self.paragraph(&b.detail, 13.0, x, cy + 8.0, end - x, pal.muted, 400, TextAlign::Leading)?;
        }
        Ok(cy + if group { 14.0 } else { 5.0 })
    }

    fn desktop_style(&mut self, b: &Block, left: f32, right: f32, y: f32) -> WinResult<f32> {
        let pal = self.palette;
        let (x, end) = (left + 15.0, right - 15.0);
        let mut cy = y + 14.0;
        cy += self.paragraph(&b.title, 15.0, x, cy, end - x, pal.text, 600, TextAlign::Leading)? + 4.0;
        cy += self.paragraph(&b.detail, 13.0, x, cy, end - x, pal.muted, 400, TextAlign::Leading)? + 10.0;
        let names = ["커스텀 데스크톱", "Windows", "Mac", "Dex"];
        let notes = ["직접 바꾼 설정 그대로", "기본 하단 작업표시줄", "다이나믹 아일랜드 + 하단바 · 나우바 끔 · 듀오 아이콘", "상단 상태 표시줄 + 전체 폭 작업표시줄"];
        let current = b.value();
        let mut bottom = cy;
        let width = ((end - x) / 4.0 - 5.4).min(139.0);
        for i in 0..4 {
            let from = x + i as f32 * (width + 5.4);
            let to = from + width;
            let frame = Rect::from_ltrb(from, cy, to, cy + width * 112.0 / 190.0 + 9.0);
            let below = frame.bottom + 8.0;
            let (name, note) = (otb_i18n::t(names[i]), otb_i18n::t(notes[i]));
            let name_h = self.p.text_height(&name, 14.0, 600, width);
            let note_h = self.p.text_height(&note, 13.0, 400, width - 6.0);
            let set = b.set.clone();
            let selected = current == i as i32;
            self.button(
                Rect::from_ltrb(from, cy, to, below + name_h + 2.0 + note_h),
                Rc::new(move || {
                    if let Some(set) = &set {
                        set(i as i32);
                    }
                }),
                |p| {
                    // ponytail: a plain frame stands for C++'s drawn desktop preview.
                    p.fill(Rect::from_ltrb(frame.left + 4.5, frame.top + 4.5, frame.right - 4.5, frame.bottom - 4.5), 10.0, pal.accent_light)?;
                    if selected {
                        p.outline(frame, 14.0, 2.5, pal.accent)?;
                    }
                    p.paragraph(&name, 14.0, 600, TextAlign::Center, Rect::from_ltrb(from, below, to, below + name_h + 2.0), pal.text)?;
                    p.paragraph(&note, 13.0, 400, TextAlign::Center, Rect::from_ltrb(from + 3.0, below + name_h + 2.0, to - 3.0, below + name_h + 4.0 + note_h), pal.muted)
                },
            )?;
            bottom = bottom.max(below + name_h + 2.0 + note_h);
        }
        Ok(bottom + 14.0)
    }

    fn expander(&mut self, b: &Block, left: f32, right: f32, y: f32) -> WinResult<f32> {
        let pal = self.palette;
        let open = self.state.borrow().expanded.contains(&key(b));
        let state = Rc::clone(&self.state);
        let k = key(b);
        let flip: Click = Rc::new(move || {
            let expanded = &mut state.borrow_mut().expanded;
            if !expanded.remove(&k) {
                expanded.insert(k);
            }
        });
        let mut cy = y;
        if b.chip {
            let label = if open { &b.detail } else { &b.title };
            let x = left + 12.0;
            let width = self.chip_width(label);
            self.chip(Rect::from_ltrb(x, cy, x + width, cy + CHIP), label, false, flip, TextAlign::Center)?;
            cy += CHIP + 10.0;
        } else {
            let x = left + 15.0;
            let header = Rect::from_ltrb(x, cy + 6.0, right - 15.0, cy + 36.0);
            let title = otb_i18n::t(&b.title);
            self.button(header, flip, |p| {
                let middle = cy + 21.0;
                p.outline(Rect::from_ltrb(x, middle - 9.0, x + 18.0, middle + 9.0), 9.0, 1.0, pal.stroke)?;
                p.named(if open { "chevron-down" } else { "chevron" }, Point::new(x + 9.0, middle), 10.0, pal.text, None)?;
                p.label(&title, 13.0, 400, TextAlign::Leading, Rect::from_ltrb(x + 26.0, middle - 11.0, right - 15.0, middle + 11.0), pal.text)
            })?;
            cy += 42.0;
        }
        if open {
            cy = self.column(&b.children, left, right, cy)?;
        }
        Ok(cy)
    }

    fn input_row(&mut self, b: &Block, left: f32, right: f32, y: f32) -> WinResult<f32> {
        let (x, end) = (left + 15.0, right - 15.0);
        let chip = self.chip_width(&b.title);
        let value = b.text.as_ref().map(|t| t()).unwrap_or_default();
        let k = key(b);
        self.input(Rect::from_ltrb(x, y, end - chip - 8.0, y + 33.0), k, value, b.masked, rgb(0xF4F8F5), rgb(0x19221E), b.submit.clone(), false)?;
        let state = Rc::clone(&self.state);
        let submit = b.submit.clone();
        self.chip(
            Rect::from_ltrb(end - chip, y + 0.5, end, y + 32.5),
            &b.title,
            false,
            Rc::new(move || {
                // The window commits the editor's words into the field before a press is handled.
                let text = state.borrow().fields.get(&k).map(|f| f.text.clone());
                if let (Some(submit), Some(text)) = (&submit, text) {
                    submit(&text);
                }
            }),
            TextAlign::Center,
        )?;
        Ok(y + 33.0 + if b.margin[3] == 12.0 { 12.0 } else { 4.0 })
    }

    fn power(&mut self, b: &Block, left: f32, right: f32, y: f32) -> WinResult<f32> {
        let pal = self.palette;
        let (x, end) = (left + 15.0, right - 15.0);
        let words = end - 105.0 - 18.0 - x;
        let cy = y + 11.0;
        let title = self.paragraph(&b.title, 14.0, x, cy, words, pal.text, 400, TextAlign::Leading)?;
        let help = self.paragraph(&b.detail, 13.0, x, cy + title + 3.0, words, pal.muted, 400, TextAlign::Leading)?;
        let tall = (title + 3.0 + help).max(33.0);
        let middle = y + 11.0 + tall / 2.0;
        let rect = Rect::from_ltrb(end - 105.0, middle - 17.0, end, middle + 17.0);
        let (get, set) = (b.get.clone(), b.set.clone());
        let commit: crate::model::Submit = Rc::new(move |text: &str| {
            let watts = text.chars().filter_map(|c| c.to_digit(10)).fold(0i32, |n, d| (n * 10 + d as i32).min(9999));
            if let (Some(get), Some(set)) = (&get, &set)
                && get() != watts
            {
                set(watts);
            }
        });
        self.input(rect, key(b), b.value().to_string(), false, pal.card, pal.text, Some(commit), true)?;
        self.stroke(rect, 12.0, 1.0, pal.stroke)?;
        Ok(y + 22.0 + tall)
    }

    fn charge(&mut self, b: &Block, left: f32, right: f32, y: f32) -> WinResult<f32> {
        let pal = self.palette;
        let (x, end, cy) = (left + 15.0, right - 15.0, y + 5.0);
        if self.draw {
            // `ChargePreview`: this PC's battery (72 % without one); the capsule grows from 56 to 90 to the right while the
            // charge plays.
            let mut power = windows::Win32::System::Power::SYSTEM_POWER_STATUS::default();
            // SAFETY: a plain status read.
            let read = unsafe { windows::Win32::System::Power::GetSystemPowerStatus(&mut power) }.is_ok();
            let level = if read && power.BatteryLifePercent <= 100 { i32::from(power.BatteryLifePercent) } else { 72 };
            let mut charge = otb_widgets::battery_pill::BatteryCharge::default();
            let started = self.state.borrow().charge_started;
            let running = started.is_some_and(|t| otb_widgets::battery_pill::charge_at(t.elapsed().as_secs_f64(), &mut charge));
            let width = 56.0 + if running { 34.0 * charge.morph } else { 0.0 };
            charge.morph = 0.0;
            let middle = cy + 22.0;
            let dark = pal.text.r > 0.5;
            let (dc, write, formats, _) = self.p.parts();
            otb_widgets::battery_pill::draw_battery_pill(dc, write, formats, Rect::from_ltrb(x + 34.0, middle - 12.0, x + 34.0 + width, middle + 12.0), Some(level), running, dark, running.then_some(charge), None)?;
        }
        let width = self.chip_width(&b.title);
        let set = b.set.clone();
        let state = Rc::clone(&self.state);
        self.chip(
            Rect::from_ltrb(end - width, cy, end, cy + 44.0),
            &b.title,
            false,
            Rc::new(move || {
                state.borrow_mut().charge_started = Some(std::time::Instant::now());
                if let Some(set) = &set {
                    set(0);
                }
            }),
            TextAlign::Center,
        )?;
        Ok(cy + 56.0)
    }

    fn wallpaper(&mut self, b: &Block, left: f32, right: f32, y: f32) -> WinResult<f32> {
        let pal = self.palette;
        let (x, end) = (left + 15.0, right - 15.0);
        let mut cy = y + 14.0;
        cy += self.paragraph(&b.title, 15.0, x, cy, end - x, pal.text, 600, TextAlign::Leading)? + 4.0;
        cy += self.paragraph(&b.detail, 13.0, x, cy, end - x, pal.muted, 400, TextAlign::Leading)? + 8.0;
        let both = b.text.as_ref().map(|t| t()).unwrap_or_else(|| "|".into());
        let (desktop, lock) = both.split_once('|').unwrap_or((&both, ""));
        for (label, file) in [("바탕화면", desktop), ("잠금화면", lock)] {
            let name = if file.is_empty() { otb_i18n::t("선택 안 함") } else { crate::model::file_name(file) };
            cy += self.paragraph(&format!("{} · {name}", otb_i18n::t(label)), 13.0, x, cy, end - x, pal.text, 400, TextAlign::Leading)?;
        }
        cy += 10.0;
        let mut cx = x - 7.0;
        for (i, label) in b.options.iter().enumerate() {
            let width = self.chip_width(label);
            if cx + width > end + 7.0 && cx > x - 7.0 {
                cx = x - 7.0;
                cy += CHIP + 6.0;
            }
            let set = b.set.clone();
            self.chip(
                Rect::from_ltrb(cx, cy, cx + width, cy + CHIP),
                label,
                false,
                Rc::new(move || {
                    if let Some(set) = &set {
                        set(i as i32);
                    }
                }),
                TextAlign::Center,
            )?;
            cx += width + 6.0;
        }
        Ok(cy + CHIP + 14.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slider_steps_and_stays_in_its_range() {
        let drag = Drag { rect: Rect::from_ltrb(0.0, 0.0, 240.0, 40.0), x: 0.0, end: 240.0, low: 50, high: 200, step: 10, key: 0, get: None, set: None };
        assert_eq!(drag.value_at(-50.0), 50);
        assert_eq!(drag.value_at(500.0), 200);
        assert_eq!(drag.value_at(120.0), 130);
        assert_eq!(argb("#80FF0000", 0).a, 128.0 / 255.0);
    }
}

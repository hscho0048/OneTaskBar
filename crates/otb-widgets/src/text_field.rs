//! Single-line editable text box with Korean IME composition tracking and selection (`native/src/ui/TextField.h`, `TextField.cpp`).

use otb_core::{Color, Point, Rect};
use otb_gfx::{ClipGuard, DeviceGeneration};
use otb_theme::{PaintCache, to_d2d_color};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_DRAW_TEXT_OPTIONS_NONE, ID2D1DeviceContext,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_HIT_TEST_METRICS, DWRITE_TEXT_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP, IDWriteFactory,
};
use windows::Win32::UI::WindowsAndMessaging::GetCaretBlinkTime;
use windows::core::Result as WinResult;
use windows_numerics::Vector2;

use crate::text::{TextAlign, TextFormatCache, draw_text};

/// Single-line text field state matching `TextField.h:15-67`.
#[derive(Debug, Clone)]
pub struct TextField {
    text: String,
    composition: String,
    caret: usize,
    anchor: usize,
    limit: usize,
    focused: bool,
    masked: bool,
    weight: u32,
    blink_start_ms: u64,
    /// High surrogate waiting for its low half from a following `WM_CHAR`.
    pending_high: Option<u16>,
    pub caret_point: Point,
    pub caret_height: f32,
    pub draw_scale: f32,
}

impl Default for TextField {
    fn default() -> Self {
        Self::new(120)
    }
}

impl TextField {
    pub fn new(max_chars: usize) -> Self {
        Self {
            text: String::new(),
            composition: String::new(),
            caret: 0,
            anchor: 0,
            limit: max_chars,
            focused: false,
            masked: false,
            weight: 400,
            blink_start_ms: 0,
            pending_high: None,
            caret_point: Point::default(),
            caret_height: 16.0,
            draw_scale: 1.0,
        }
    }

    #[inline]
    pub fn set_masked(&mut self, masked: bool) {
        self.masked = masked;
        if masked {
            // A secret is typed into room made once, so no insert moves (and leaves behind) the old buffer.
            self.text.reserve(self.limit * 4);
        }
    }

    /// Zeroes the text and the composition in place, then empties them (a password after its use and when the
    /// panel hides).
    // ponytail: the short-lived copies made while typing or drawing (`insert`'s filtered run, `shown`) are not
    // wiped; a locked field type if that ever matters.
    pub fn wipe(&mut self, now_ms: u64) {
        use zeroize::Zeroize;
        self.text.zeroize();
        self.composition.zeroize();
        (self.caret, self.anchor, self.pending_high) = (0, 0, None);
        self.blink_start_ms = now_ms;
    }

    #[inline]
    pub fn masked(&self) -> bool {
        self.masked
    }

    #[inline]
    pub fn set_weight(&mut self, weight: u32) {
        self.weight = weight;
    }

    #[inline]
    pub fn focused(&self) -> bool {
        self.focused
    }

    #[inline]
    pub fn composing(&self) -> bool {
        !self.composition.is_empty()
    }

    #[inline]
    pub fn committed(&self) -> &str {
        &self.text
    }

    #[inline]
    pub fn has_selection(&self) -> bool {
        self.anchor != self.caret
    }

    #[inline]
    pub fn selection_range(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }

    #[inline]
    pub fn blink_milliseconds() -> u32 {
        // SAFETY: `GetCaretBlinkTime` is a parameterless user32 system query.
        let blink = unsafe { GetCaretBlinkTime() };
        if blink == 0 || blink == u32::MAX {
            530
        } else {
            blink
        }
    }

    #[inline]
    pub fn caret_on(&self, now_ms: u64, blink_ms: u32) -> bool {
        if !self.focused || blink_ms == 0 {
            return false;
        }
        (now_ms.saturating_sub(self.blink_start_ms) / blink_ms as u64).is_multiple_of(2)
    }

    pub fn set_focus(&mut self, focused: bool, now_ms: u64) {
        self.focused = focused;
        self.blink_start_ms = now_ms;
        if !focused && !self.composition.is_empty() {
            // Commits pending IME composition when leaving focus (`TextField.cpp:39-46`).
            let comp = std::mem::take(&mut self.composition);
            self.insert(&comp, now_ms);
        }
    }

    /// Returns visible string with IME composition inserted at `caret` (`TextField.cpp:22-27`).
    pub fn shown(&self) -> String {
        if self.composition.is_empty() {
            return self.text.clone();
        }
        let byte_idx = char_to_byte_index(&self.text, self.caret);
        let mut out = String::with_capacity(self.text.len() + self.composition.len());
        out.push_str(&self.text[..byte_idx]);
        out.push_str(&self.composition);
        out.push_str(&self.text[byte_idx..]);
        out
    }

    pub fn set_text(&mut self, value: &str, now_ms: u64) {
        if self.masked {
            self.wipe(now_ms);
            self.text.extend(value.chars().take(self.limit));
        } else {
            self.text = value.chars().take(self.limit).collect();
        }
        self.composition.clear();
        let chars = self.text.chars().count();
        self.caret = chars;
        self.anchor = chars;
        self.blink_start_ms = now_ms;
    }

    pub fn clear(&mut self, now_ms: u64) {
        self.set_text("", now_ms);
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.chars().count();
    }

    pub fn selected_text(&self) -> Option<String> {
        if !self.has_selection() || self.masked {
            return None;
        }
        let (from, to) = self.selection_range();
        Some(self.text.chars().skip(from).take(to - from).collect())
    }

    pub fn erase_selection(&mut self) {
        if !self.has_selection() {
            return;
        }
        let (from, to) = self.selection_range();
        let b0 = char_to_byte_index(&self.text, from);
        let b1 = char_to_byte_index(&self.text, to);
        self.text.replace_range(b0..b1, "");
        self.caret = from;
        self.anchor = from;
    }

    /// Inserts filtered single-line characters up to `limit` (`TextField.cpp:63-73`).
    pub fn insert(&mut self, value: &str, now_ms: u64) {
        self.erase_selection();
        let current_len = self.text.chars().count();
        let room = self.limit.saturating_sub(current_len);
        let clean: String = value
            .chars()
            .filter(|&c| (c as u32) >= 0x20 && c as u32 != 0x7F)
            .take(room)
            .collect();
        let inserted = clean.chars().count();
        let byte_idx = char_to_byte_index(&self.text, self.caret);
        self.text.insert_str(byte_idx, &clean);
        self.caret += inserted;
        self.anchor = self.caret;
        self.blink_start_ms = now_ms;
    }

    pub fn backspace(&mut self, now_ms: u64) {
        if self.has_selection() {
            self.erase_selection();
        } else if self.caret > 0 {
            self.caret -= 1;
            let b0 = char_to_byte_index(&self.text, self.caret);
            let b1 = char_to_byte_index(&self.text, self.caret + 1);
            self.text.replace_range(b0..b1, "");
            self.anchor = self.caret;
        }
        self.blink_start_ms = now_ms;
    }

    pub fn delete(&mut self, now_ms: u64) {
        if self.has_selection() {
            self.erase_selection();
        } else {
            let total = self.text.chars().count();
            if self.caret < total {
                let b0 = char_to_byte_index(&self.text, self.caret);
                let b1 = char_to_byte_index(&self.text, self.caret + 1);
                self.text.replace_range(b0..b1, "");
            }
            self.anchor = self.caret;
        }
        self.blink_start_ms = now_ms;
    }

    pub fn move_left(&mut self, shift: bool, now_ms: u64) {
        if self.has_selection() && !shift {
            self.caret = self.caret.min(self.anchor);
        } else if self.caret > 0 {
            self.caret -= 1;
        }
        if !shift {
            self.anchor = self.caret;
        }
        self.blink_start_ms = now_ms;
    }

    pub fn move_right(&mut self, shift: bool, now_ms: u64) {
        let len = self.text.chars().count();
        if self.has_selection() && !shift {
            self.caret = self.caret.max(self.anchor);
        } else if self.caret < len {
            self.caret += 1;
        }
        if !shift {
            self.anchor = self.caret;
        }
        self.blink_start_ms = now_ms;
    }

    pub fn home(&mut self, shift: bool, now_ms: u64) {
        self.caret = 0;
        if !shift {
            self.anchor = 0;
        }
        self.blink_start_ms = now_ms;
    }

    pub fn end(&mut self, shift: bool, now_ms: u64) {
        self.caret = self.text.chars().count();
        if !shift {
            self.anchor = self.caret;
        }
        self.blink_start_ms = now_ms;
    }

    /// Drops an in-flight IME composition (`WM_IME_ENDCOMPOSITION`). Returns `true` if one existed.
    pub fn clear_composition(&mut self, now_ms: u64) -> bool {
        let had = !self.composition.is_empty();
        self.composition.clear();
        if had {
            self.blink_start_ms = now_ms;
        }
        had
    }

    /// Inserts clipboard text as one line: CR/LF become spaces (`TextField.cpp:96-109`).
    pub fn paste(&mut self, raw: &str, now_ms: u64) {
        let line: String = raw.chars().map(|c| if c == '\r' || c == '\n' { ' ' } else { c }).collect();
        self.insert(&line, now_ms);
    }

    /// Feeds one `WM_CHAR` UTF-16 unit, pairing surrogates so astral characters (emoji) arrive whole.
    pub fn insert_utf16_unit(&mut self, unit: u16, now_ms: u64) {
        let ch = if (0xD800..0xDC00).contains(&unit) {
            self.pending_high = Some(unit);
            return;
        } else if (0xDC00..0xE000).contains(&unit) {
            let Some(high) = self.pending_high.take() else {
                return;
            };
            char::decode_utf16([high, unit]).next().and_then(Result::ok)
        } else {
            self.pending_high = None;
            char::from_u32(u32::from(unit))
        };
        if let Some(c) = ch {
            let mut buf = [0u8; 4];
            self.insert(c.encode_utf8(&mut buf), now_ms);
        }
    }

    pub fn update_ime(&mut self, result_str: Option<&str>, comp_str: Option<&str>, now_ms: u64) {
        if let Some(res) = result_str {
            self.composition.clear();
            self.insert(res, now_ms);
        }
        if let Some(comp) = comp_str {
            if !comp.is_empty() {
                self.erase_selection();
            }
            self.composition = comp.to_owned();
            self.blink_start_ms = now_ms;
        }
    }

    /// Renders text (or localized placeholder), IME composition underline, selection, and caret (`TextField.cpp:234-290`).
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        ctx: &ID2D1DeviceContext,
        write_factory: &IDWriteFactory,
        formats: &mut TextFormatCache,
        paint_cache: &mut PaintCache,
        generation: DeviceGeneration,
        box_rect: Rect,
        size: f32,
        ink: Color,
        placeholder: &str,
        placeholder_ink: Color,
        now_ms: u64,
    ) -> WinResult<()> {
        let format = formats.message(write_factory, size, self.weight, TextAlign::Leading, false)?;
        let mut shown = self.shown();
        if self.masked {
            let count = shown.chars().count();
            shown = std::iter::repeat_n('\u{25CF}', count).collect();
        }
        let d2d_box = D2D_RECT_F {
            left: box_rect.left,
            top: box_rect.top,
            right: box_rect.right,
            bottom: box_rect.bottom,
        };
        let _clip = ClipGuard::push(ctx, &d2d_box, D2D1_ANTIALIAS_MODE_ALIASED);

        if shown.is_empty() && !placeholder.is_empty() {
            draw_text(
                ctx,
                paint_cache,
                generation,
                placeholder,
                &format,
                box_rect,
                placeholder_ink,
            )?;
        }

        let wide: Vec<u16> = shown.encode_utf16().collect();
        let (caret_prefix_u16, comp_u16) =
            display_caret_and_comp_u16(&self.text, &self.composition, self.caret, self.masked);
        let caret_u16 = caret_prefix_u16 + comp_u16;

        // SAFETY: DirectWrite layout and D2D draw operations remain scoped within `_clip` (`ClipGuard`).
        unsafe {
            let layout = write_factory.CreateTextLayout(
                &wide,
                &format,
                10_000.0,
                box_rect.height().max(1.0),
            )?;
            layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;

            let mut caret_x = 0.0f32;
            let mut caret_y = 0.0f32;
            let mut hit = DWRITE_HIT_TEST_METRICS::default();
            let _ = layout.HitTestTextPosition(
                caret_u16,
                false,
                &mut caret_x,
                &mut caret_y,
                &mut hit,
            );

            let width = box_rect.width();
            let shift = (caret_x - (width - 4.0)).max(0.0);
            let left = box_rect.left - shift;

            if !self.composition.is_empty() {
                let _ = layout.SetUnderline(
                    true,
                    DWRITE_TEXT_RANGE {
                        startPosition: caret_prefix_u16,
                        length: comp_u16,
                    },
                );
            }

            if self.has_selection() && self.composition.is_empty() {
                let (from, to) = self.selection_range();
                let (from_u16, len_u16) =
                    display_selection_u16(&self.text, from, to, self.masked);
                let mut count = 0u32;
                let _ = layout.HitTestTextRange(from_u16, len_u16, 0.0, 0.0, None, &mut count);
                if count > 0 {
                    let mut ranges = vec![DWRITE_HIT_TEST_METRICS::default(); count as usize];
                    if layout
                        .HitTestTextRange(from_u16, len_u16, 0.0, 0.0, Some(&mut ranges), &mut count)
                        .is_ok()
                    {
                        let sel_brush = paint_cache.brush(
                            ctx,
                            generation,
                            Color::from_rgba8(0x8D, 0xB7, 255, (0.45 * 255.0) as u8),
                        )?;
                        for r in ranges {
                            ctx.FillRectangle(
                                &D2D_RECT_F {
                                    left: left + r.left,
                                    top: box_rect.top + r.top,
                                    right: left + r.left + r.width,
                                    bottom: box_rect.top + r.top + r.height,
                                },
                                &sel_brush,
                            );
                        }
                    }
                }
            }

            let ink_brush = paint_cache.brush(ctx, generation, ink)?;
            let _ = to_d2d_color(ink);
            ctx.DrawTextLayout(
                Vector2 {
                    X: left,
                    Y: box_rect.top,
                },
                &layout,
                &ink_brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            );
            self.caret_height = if hit.height > 0.0 {
                hit.height
            } else {
                size * 1.3
            };
            self.caret_point = Point::new(left + caret_x, box_rect.top + hit.top);

            let blink_ms = Self::blink_milliseconds();
            if self.caret_on(now_ms, blink_ms) {
                let x = left + caret_x;
                ctx.FillRectangle(
                    &D2D_RECT_F {
                        left: x,
                        top: box_rect.top + hit.top,
                        right: x + 1.0,
                        bottom: box_rect.top + hit.top + self.caret_height,
                    },
                    &ink_brush,
                );
            }
        }
        Ok(())
    }
}

/// Maps scalar indices in `text`/`composition` to display UTF-16 code-unit offsets (1 per `●` when `masked`).
#[inline]
fn display_caret_and_comp_u16(
    text: &str,
    composition: &str,
    caret: usize,
    masked: bool,
) -> (u32, u32) {
    if masked {
        let prefix = caret.min(text.chars().count()) as u32;
        let comp_u16 = composition.chars().count() as u32;
        (prefix, comp_u16)
    } else {
        let prefix: u32 = text.chars().take(caret).map(|c| c.len_utf16() as u32).sum();
        let comp_u16 = composition.encode_utf16().count() as u32;
        (prefix, comp_u16)
    }
}

#[inline]
fn display_selection_u16(text: &str, from: usize, to: usize, masked: bool) -> (u32, u32) {
    if masked {
        let total = text.chars().count();
        let f = from.min(total);
        let t = to.clamp(f, total);
        (f as u32, (t - f) as u32)
    } else {
        let from_u16: u32 = text.chars().take(from).map(|c| c.len_utf16() as u32).sum();
        let len_u16: u32 = text
            .chars()
            .skip(from)
            .take(to.saturating_sub(from))
            .map(|c| c.len_utf16() as u32)
            .sum();
        (from_u16, len_u16)
    }
}

fn char_to_byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(idx, _)| idx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_masked_field_types_in_place_and_wipes_to_zero() {
        let mut f = TextField::new(63);
        f.set_masked(true);
        let room = f.text.as_ptr();
        f.insert("p&ss<w>rd'\"", 0);
        f.paste("한글비번", 0);
        assert_eq!(f.text.as_ptr(), room, "typing a secret never moves its buffer");
        f.select_all();
        assert_eq!(f.selected_text(), None, "a password is never copied");
        let (ptr, cap) = (f.text.as_ptr(), f.text.capacity());
        f.wipe(0);
        assert!(f.committed().is_empty());
        // SAFETY: the buffer is still owned by the field (wipe keeps its room); only read back.
        let left = unsafe { std::slice::from_raw_parts(ptr, cap) };
        assert!(left.iter().all(|&b| b == 0), "the wiped room holds no plaintext");
    }

    #[test]
    fn paste_flattens_lines_and_wm_char_pairs_surrogates() {
        let mut f = TextField::new(50);
        f.paste("a\r\nb\nc", 0);
        assert_eq!(f.committed(), "a  b c");
        f.clear(0);
        let units: Vec<u16> = "x😀".encode_utf16().collect();
        for u in units {
            f.insert_utf16_unit(u, 0);
        }
        assert_eq!(f.committed(), "x😀");
        f.insert_utf16_unit(0xDC00, 0); // orphan low surrogate is dropped
        assert_eq!(f.committed(), "x😀");
        f.update_ime(None, Some("한"), 0);
        assert!(f.clear_composition(1));
        assert!(!f.clear_composition(2));
    }

    #[test]
    fn handles_korean_ime_composition_selection_and_password_masking() {
        let mut field = TextField::new(32);
        field.set_focus(true, 0);
        field.insert("Hello ", 10);
        field.update_ime(None, Some("ㅎ"), 20);
        assert!(field.composing());
        assert_eq!(field.shown(), "Hello ㅎ");

        field.update_ime(Some("한"), None, 30);
        assert!(!field.composing());
        assert_eq!(field.committed(), "Hello 한");

        field.select_all();
        assert_eq!(field.selected_text().as_deref(), Some("Hello 한"));
        field.set_masked(true);
        assert_eq!(field.selected_text(), None);
    }

    #[test]
    fn repro_masked_emoji_caret_position_matches_bullets() {
        let _com = otb_gfx::ComApartment::sta().expect("COM STA");
        let dev = otb_gfx::GraphicsDevice::new().expect("graphics device");
        // SAFETY: creating device context for DirectWrite hit-testing in draw().
        let ctx = unsafe {
            dev.d2d_device()
                .CreateDeviceContext(
                    windows::Win32::Graphics::Direct2D::D2D1_DEVICE_CONTEXT_OPTIONS_NONE,
                )
                .expect("d2d ctx")
        };
        let mut formats = TextFormatCache::new(dev.write_factory());
        let mut paint_cache = PaintCache::default();
        let box_rect = Rect::from_xywh(0.0, 0.0, 200.0, 30.0);

        // Masked "abc" with caret after index 2 ("ab|c") -> "●●|●"
        let mut ascii = TextField::new(32);
        ascii.set_focus(true, 0);
        ascii.set_masked(true);
        ascii.set_text("abc", 0);
        ascii.move_left(false, 0); // caret = 2
        ascii
            .draw(
                &ctx,
                dev.write_factory(),
                &mut formats,
                &mut paint_cache,
                dev.generation(),
                box_rect,
                14.0,
                Color::WHITE,
                "",
                Color::WHITE,
                0,
            )
            .expect("draw ascii");

        // Masked "a😀b" with caret after index 2 ("a😀|b") -> must ALSO be "●●|●" at exact same caret_point.x!
        let mut emoji = TextField::new(32);
        emoji.set_focus(true, 0);
        emoji.set_masked(true);
        emoji.set_text("a😀b", 0);
        emoji.move_left(false, 0); // caret = 2 (after '😀')
        emoji
            .draw(
                &ctx,
                dev.write_factory(),
                &mut formats,
                &mut paint_cache,
                dev.generation(),
                box_rect,
                14.0,
                Color::WHITE,
                "",
                Color::WHITE,
                0,
            )
            .expect("draw emoji");

        assert!(
            (ascii.caret_point.x - emoji.caret_point.x).abs() < 1e-3,
            "masked emoji caret ({}) drifted from 3-bullet reference ({})",
            emoji.caret_point.x,
            ascii.caret_point.x
        );

        // Selection UTF-16 range and IME composition offset also use bullet (1 UTF-16 unit/char) when masked.
        assert_eq!(display_selection_u16("a😀b", 1, 3, true), (1, 2));
        assert_eq!(display_caret_and_comp_u16("a😀b", "ㅎ", 2, true), (2, 1));
    }
}

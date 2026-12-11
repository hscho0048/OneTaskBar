//! The squircle island (`IslandSquircle.cpp`, `SquircleIsland`, from the owner's One UI phone videos): a black pill
//! with the cover or the activity's tile and its words at the right, slivers beside it for the activities before and
//! after, a split into two blobs when it changes, and a card that drops below, turns to the cover's dark glass and
//! fills in.
//!
//! One corner for every shape (plan §1.3): the continuous G2 curve, a capsule where it reaches half the height. The
//! C++ mixed two superellipses (2.6 outlines, 3.2 tiles) and jumped from a circular end to 2.6 as the pill grew.

use std::cell::RefCell;

use otb_core::{Color, Point, Rect};
use otb_theme::{CornerShape, DrawCtx, fill_shape, stroke_shape};
use otb_widgets::text::{TextAlign, draw_text};
use otb_winrt::media_session::MediaState;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN};
use windows::Win32::Graphics::Direct2D::{D2D1_QUADRATIC_BEZIER_SEGMENT, ID2D1Bitmap, ID2D1Geometry};
use windows::core::{Interface, Result as WinResult};
use windows_numerics::{Matrix3x2, Vector2};

use crate::host::{Kit, Spot, activity_glyph, activity_of, activity_text, clock, current_position, draw_activity_card, draw_level, draw_notice, glyph, rect, rgb, soft};
use crate::state::{Content, IslandState, Kind, SQUIRCLE_CARD_RADIUS, Source, smooth};

const SPEAKER: &str = "M3,9 L7,9 12,5 12,19 7,15 3,15 Z";
const NEAR_WAVE: &str = "M15.5,8 Q19.5,12 15.5,16";
const SHUFFLE: &str = "M3,7 L7,7 C11,7 13,17 17,17 L21,17 M18,14 L21,17 18,20 M3,17 L7,17 C9,17 10,15 11,13 M13,11 C14,9 15,7 17,7 L21,7 M18,4 L21,7 18,10";
const PREVIOUS: &str = "M18,5 L8,12 18,19 Z";
const PREVIOUS_BAR: &str = "M6,5 L6,19";
const NEXT: &str = "M6,5 L16,12 6,19 Z";
const NEXT_BAR: &str = "M18,5 L18,19";
const PLAY: &str = "M8,5 L19,12 8,19 Z";

/// The cover's colours (`ArtworkPalette`): the background tone behind the card, the rim, the progress's accent.
/// ponytail: the mean colour, and the accent lifted towards white; C++ picked a dominant swatch.
#[derive(Debug, Clone, Copy)]
struct Palette {
    tone: Color,
    rim: Color,
    accent: Color,
}

impl Default for Palette {
    fn default() -> Self {
        let grey = Color::from_rgba8(0x3A, 0x3F, 0x4A, 255);
        Self { tone: grey, rim: grey, accent: Color::from_rgba8(0x8A, 0xB4, 0xF8, 255) }
    }
}

thread_local! {
    /// The palette of the cover last seen (held, so another picture cannot take its address), worked out once per
    /// track.
    static PALETTE: RefCell<(Option<otb_winrt::media_cover::CoverImage>, Palette)> = RefCell::new((None, Palette::default()));
}

fn palette(media: &MediaState) -> Palette {
    let Some(cover) = &media.cover else { return Palette::default() };
    PALETTE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.0.as_ref() != Some(cover) {
            let (mut r, mut g, mut b, mut n) = (0f64, 0f64, 0f64, 0f64);
            for px in cover.0.pixels.chunks_exact(4).step_by(3) {
                let a = f64::from(px[3]) / 255.0;
                if a < 0.5 {
                    continue;
                }
                b += f64::from(px[0]) / a;
                g += f64::from(px[1]) / a;
                r += f64::from(px[2]) / a;
                n += 1.0;
            }
            let mean = if n > 0.0 { Color::new((r / n / 255.0) as f32, (g / n / 255.0) as f32, (b / n / 255.0) as f32, 1.0) } else { Palette::default().tone };
            let lift = |c: f32| c + (1.0 - c) * 0.35;
            *cache = (Some(cover.clone()), Palette { tone: mean, rim: mean, accent: Color::new(lift(mean.r), lift(mean.g), lift(mean.b), 1.0) });
        }
        cache.1
    })
}

fn blend(a: Color, b: Color, k: f32) -> Color {
    Color::new(a.r + (b.r - a.r) * k, a.g + (b.g - a.g) * k, a.b + (b.b - a.b) * k, a.a + (b.a - a.a) * k)
}

/// The shape of `box_` with corners `radius`: a capsule where that reaches half its height, else G2.
fn outline(box_: Rect, radius: f32) -> CornerShape {
    let half = (box_.right - box_.left).min(box_.bottom - box_.top) / 2.0;
    if radius >= half - 0.5 { CornerShape::Pill } else { CornerShape::g2(radius) }
}

fn fill(dc: &mut DrawCtx<'_>, box_: Rect, radius: f32, colour: Color) -> WinResult<()> {
    if box_.right - box_.left < 1.0 || box_.bottom - box_.top < 1.0 {
        return Ok(());
    }
    fill_shape(dc, box_, outline(box_, radius), colour)
}

/// The cover filling `box_` as a G2 tile (its grey place without one), at `opacity`.
fn art(dc: &mut DrawCtx<'_>, cover: Option<&ID2D1Bitmap>, box_: Rect, radius: f32, opacity: f32) -> WinResult<()> {
    let shape = if radius <= 0.0 { CornerShape::g2(0.0) } else { CornerShape::g2(radius) };
    let Some(bitmap) = cover else {
        return fill_shape(dc, box_, shape, Color::from_rgba8(0x3A, 0x3F, 0x4A, (opacity * 255.0) as u8));
    };
    let geometry: ID2D1Geometry = dc.geom_cache.get_or_build(dc.factory, box_, shape)?;
    // SAFETY: a bitmap brush over the cover, the origin-built geometry placed at the box.
    unsafe {
        let size = bitmap.GetSize();
        let (w, h) = (box_.right - box_.left, box_.bottom - box_.top);
        let k = (w / size.width).max(h / size.height);
        let brush = dc.ctx.CreateBitmapBrush(bitmap, None, None)?;
        brush.SetTransform(&Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: (w - size.width * k) / 2.0, M32: (h - size.height * k) / 2.0 });
        brush.SetOpacity(opacity);
        let mut before = Matrix3x2::identity();
        dc.ctx.GetTransform(&mut before);
        dc.ctx.SetTransform(&(Matrix3x2::translation(box_.left, box_.top) * before));
        dc.ctx.FillGeometry(&geometry, &brush, None);
        dc.ctx.SetTransform(&before);
    }
    Ok(())
}

fn disc(dc: &mut DrawCtx<'_>, centre: Point, radius: f32, colour: Color) -> WinResult<()> {
    fill_shape(dc, Rect::from_ltrb(centre.x - radius, centre.y - radius, centre.x + radius, centre.y + radius), CornerShape::Circle, colour)
}

/// The squircle island and what it shows (`RenderSquircle`).
pub(crate) fn draw(dc: &mut DrawCtx<'_>, kit: &mut Kit<'_, '_>, state: &IslandState, media: &MediaState, scale: f32, elapsed: f64) -> WinResult<()> {
    let colours = palette(media);
    let (now, before, age) = (state.content, state.before, state.content_age);
    let words = smooth((age - if now.kind == Kind::Card { 0.24 } else if before.kind == Kind::Card { 0.1 } else { 0.14 }) / 0.16);
    let leaving = 1.0 - smooth(age / 0.1);
    let swapping = now.kind == Kind::Compact && before.kind == Kind::Compact && state.swap != 0 && age < 0.36;
    let current = state.current;
    let height = current.bottom - current.top;
    let radius = match now.kind {
        Kind::Card => SQUIRCLE_CARD_RADIUS.min(height / 2.0),
        Kind::Notice => 29.0,
        _ => height / 2.0,
    };
    // The body: black; the media card turns to the cover's dark glass as it grows (the screen showing through a
    // moment while it takes its colour).
    let black = Color::from_rgba8(0, 0, 0, 255);
    let glass = Color::new(colours.tone.r * 0.6, colours.tone.g * 0.6, colours.tone.b * 0.6, 0.96);
    let mut face = black;
    if now.kind == Kind::Card && now.source == Source::Media {
        face = blend(black, glass, smooth((age - 0.12) / 0.2));
        face.a -= 0.2 * (std::f32::consts::PI * ((age as f32 - 0.12) / 0.24).clamp(0.0, 1.0)).sin();
    } else if before.kind == Kind::Card && before.source == Source::Media && age < 0.12 {
        face = blend(glass, black, smooth(age / 0.1));
    }

    if swapping {
        // Two blobs: the old one gives way from its side while the new one grows from the other.
        let k = smooth((age - 0.03) / 0.3);
        let bell = (std::f32::consts::PI * k).sin();
        let whole = Rect::from_ltrb(current.left - 7.0 * bell, current.top, current.right + 7.0 * bell, current.bottom);
        let gap = 4.0 * (bell * 3.0).min(1.0);
        let share = (whole.right - whole.left - gap) * k;
        let (old, fresh) = if state.swap > 0 {
            (Rect::from_ltrb(whole.left, whole.top, whole.right - share - gap, whole.bottom), Rect::from_ltrb(whole.right - share, whole.top, whole.right, whole.bottom))
        } else {
            (Rect::from_ltrb(whole.left + share + gap, whole.top, whole.right, whole.bottom), Rect::from_ltrb(whole.left, whole.top, whole.left + share, whole.bottom))
        };
        fill(dc, old, radius, black)?;
        fill(dc, fresh, radius, black)?;
        content(dc, kit, before, state.from, leaving, old, radius, state, media, elapsed, &colours)?;
        let within = if age > 0.3 { current } else { fresh };
        content(dc, kit, now, state.to, smooth((age - 0.24) / 0.16), within, radius, state, media, elapsed, &colours)?;
        kit.spots.clear();
        return Ok(());
    }

    // The rim in the cover's colour and the slivers come after the words.
    let dress = if now.kind == Kind::Compact { smooth((age - 0.26) / 0.15) } else { 0.0 };
    fill(dc, current, radius, face)?;
    stroke_shape(dc, current, outline(current, radius), Color::new(0.0, 0.0, 0.0, 0.34), 1.0 / scale.max(1.0))?;
    if dress > 0.0 && now.source == Source::Media {
        let out = Rect::from_ltrb(current.left - 0.5, current.top - 0.5, current.right + 0.5, current.bottom + 0.5);
        let line = Color::new(colours.rim.r * 0.72, colours.rim.g * 0.72, colours.rim.b * 0.72, dress);
        stroke_shape(dc, out, outline(out, radius + 0.5), line, 1.2)?;
    }
    if dress > 0.0 {
        for side in [-1, 1] {
            let Some(box_) = state.sliver(side) else { continue };
            sliver(dc, box_, side, Color::new(0.24, 0.27, 0.33, 0.92 * dress))?;
        }
    }
    if leaving > 0.0 && before.kind != Kind::Idle && age < 0.1 {
        content(dc, kit, before, state.from, leaving, current, radius, state, media, elapsed, &colours)?;
        kit.spots.clear();
    }
    content(dc, kit, now, state.to, words, current, radius, state, media, elapsed, &colours)
}

/// A "(" or ")" beside the pill for the activities before or after its own.
fn sliver(dc: &mut DrawCtx<'_>, box_: Rect, side: i32, ink: Color) -> WinResult<()> {
    let x = if side < 0 { box_.right - 1.0 } else { box_.left + 1.0 };
    // SAFETY: a path built and drawn on the live context.
    unsafe {
        let path = dc.factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        sink.BeginFigure(Vector2 { X: x, Y: box_.top + 1.0 }, D2D1_FIGURE_BEGIN_HOLLOW);
        sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT {
            point1: Vector2 { X: x + side as f32 * 7.0, Y: (box_.top + box_.bottom) / 2.0 },
            point2: Vector2 { X: x, Y: box_.bottom - 1.0 },
        });
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()?;
        let brush = dc.paint_cache.brush(dc.ctx, dc.generation, ink)?;
        dc.ctx.DrawGeometry(&path, &brush, 2.6, None);
    }
    Ok(())
}

/// The pill's old or new content laid out in `box_`, shown inside `within` (`draw` in `RenderSquircle`).
#[allow(clippy::too_many_arguments)]
fn content(dc: &mut DrawCtx<'_>, kit: &mut Kit<'_, '_>, what: Content, box_: Rect, opacity: f32, within: Rect, corner: f32, state: &IslandState, media: &MediaState, elapsed: f64, colours: &Palette) -> WinResult<()> {
    if opacity <= 0.0 || what.kind == Kind::Idle {
        return Ok(());
    }
    let clip: ID2D1Geometry = dc.geom_cache.get_or_build(dc.factory, within, outline(within, corner.min((within.bottom - within.top) / 2.0)))?;
    soft(dc, (1.0 - opacity) * 6.0, opacity, &clip, within, &mut |dc| match what.kind {
        Kind::Compact => compact(dc, kit, box_, what.source, media),
        Kind::Volume | Kind::Charge => draw_level(dc, kit.glyphs, kit.text, box_, &what, state.level_shown, elapsed),
        Kind::Card if what.source == Source::Media => card(dc, kit, box_, media, elapsed, colours),
        Kind::Card => draw_activity_card(dc, kit, box_, what.source),
        Kind::Notice => draw_notice(dc, kit, box_),
        Kind::Idle => Ok(()),
    })
}

/// The squircle pill (`SquircleCompact`): the cover's tile and the title at the right (fading out where a long one
/// runs out), or the activity's coloured tile with its mark and its time.
fn compact(dc: &mut DrawCtx<'_>, kit: &mut Kit<'_, '_>, box_: Rect, source: Source, media: &MediaState) -> WinResult<()> {
    let middle = (box_.top + box_.bottom) / 2.0;
    let high = box_.bottom - box_.top;
    if source == Source::Media {
        art(dc, kit.cover, Rect::from_ltrb(box_.left + 2.0, box_.top + 2.0, box_.left + 40.0, box_.bottom - 2.0), (high - 4.0) / 2.0, 1.0)?;
        let area = Rect::from_ltrb(box_.left + 52.0, box_.top, box_.right - 8.0, box_.bottom);
        let format = kit.text.formats.message(kit.text.write, 11.5, 600, TextAlign::Trailing, false)?;
        let wide = otb_widgets::text::measure_text_width(kit.text.write, &format, &media.title);
        if wide <= area.right - area.left {
            return draw_text(dc.ctx, dc.paint_cache, dc.generation, &media.title, &format, area, Color::WHITE);
        }
        // Too long: from the left, fading at the right edge. ponytail: C++ also runs it back and forth.
        let leading = kit.text.formats.message(kit.text.write, 11.5, 600, TextAlign::Leading, false)?;
        let fade = otb_theme::build_linear_gradient_brush(dc.ctx, &[(0.0, Color::WHITE), (0.78, Color::WHITE), (1.0, Color::new(1.0, 1.0, 1.0, 0.0))], (area.left, 0.0), (area.right, 0.0))?;
        let params = windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS1 {
            contentBounds: rect(area),
            geometricMask: std::mem::ManuallyDrop::new(None),
            maskAntialiasMode: windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(),
            opacity: 1.0,
            opacityBrush: std::mem::ManuallyDrop::new(Some(fade.cast()?)),
            layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS1_NONE,
        };
        // SAFETY: the layer is popped below on the same context.
        unsafe { dc.ctx.PushLayer(&params, None) };
        let out = draw_text(dc.ctx, dc.paint_cache, dc.generation, &media.title, &leading, area, Color::WHITE);
        // SAFETY: pops the layer pushed above.
        unsafe { dc.ctx.PopLayer() };
        drop(std::mem::ManuallyDrop::into_inner(params.opacityBrush));
        return out;
    }
    let Some(item) = activity_of(kit, source) else { return Ok(()) };
    let tile = Rect::from_ltrb(box_.left + 2.0, middle - (high - 4.0) / 2.0, box_.left + high - 2.0, middle + (high - 4.0) / 2.0);
    fill_shape(dc, tile, CornerShape::g2((high - 4.0) / 2.0), rgb(item.kind.accent_color_rgb(), 1.0))?;
    activity_glyph(dc, kit.glyphs, item.kind, Point::new((tile.left + tile.right) / 2.0, middle), 12.0, Color::WHITE)?;
    let format = kit.text.formats.message(kit.text.write, 11.5, 600, TextAlign::Trailing, false)?;
    let ink = if item.running { Color::WHITE } else { Color::new(1.0, 1.0, 1.0, 0.6) };
    draw_text(dc.ctx, dc.paint_cache, dc.generation, &activity_text(&item, false), &format, Rect::from_ltrb(tile.right + 2.0, box_.top, box_.right - 9.0, box_.bottom), ink)
}

/// The squircle media card (`SquircleCard`): the cover blown up behind and darkened at its sides, the output device,
/// the title line, the progress with its waves and ringed knob, the times, and shuffle, previous, play or pause,
/// next, repeat.
fn card(dc: &mut DrawCtx<'_>, kit: &mut Kit<'_, '_>, box_: Rect, media: &MediaState, elapsed: f64, colours: &Palette) -> WinResult<()> {
    let (x, y) = (box_.left, box_.top);
    let (w, h) = (box_.right - box_.left, box_.bottom - box_.top);
    let white = |a: f32| Color::new(1.0, 1.0, 1.0, a);
    let glass = Color::new(colours.tone.r * 0.6, colours.tone.g * 0.6, colours.tone.b * 0.6, 1.0);
    if kit.cover.is_some() {
        let picture = Rect::from_ltrb(x + w * 0.16, y, box_.right - w * 0.16, box_.bottom);
        art(dc, kit.cover, picture, 0.0, 0.5)?;
        let clear = Color { a: 0.0, ..glass };
        let sides = otb_theme::build_linear_gradient_brush(dc.ctx, &[(0.0, glass), (0.5, clear), (1.0, glass)], (picture.left, 0.0), (picture.right, 0.0))?;
        let shade = dc.paint_cache.brush(dc.ctx, dc.generation, Color::new(0.0, 0.0, 0.0, 0.28))?;
        // SAFETY: fills on the live context.
        unsafe {
            dc.ctx.FillRectangle(&rect(Rect::from_ltrb(picture.left - 1.0, y, picture.right + 1.0, box_.bottom)), &sides);
            dc.ctx.FillRectangle(&rect(Rect::from_ltrb(x, y + h * 0.55, box_.right, box_.bottom)), &shade);
        }
    }
    let small = kit.text.formats.message(kit.text.write, 10.5, 600, TextAlign::Leading, false)?;
    draw_text(dc.ctx, dc.paint_cache, dc.generation, kit.device, &small, Rect::from_ltrb(x + 27.0, y + 14.0, x + w - 70.0, y + 30.0), white(0.92))?;
    glyph(dc, kit.glyphs, SPEAKER, Point::new(x + 321.0, y + 22.0), 18.0, Color::WHITE, true)?;
    glyph(dc, kit.glyphs, NEAR_WAVE, Point::new(x + 321.0, y + 22.0), 18.0, Color::WHITE, false)?;
    kit.spots.push((Rect::from_ltrb(x + 303.0, y + 6.0, x + 341.0, y + 40.0), Spot::Output));
    let line = if media.artist.is_empty() { format!("\u{266a}  {}", media.title) } else { format!("\u{266a}  {}  \u{2022}  {}", media.title, media.artist) };
    let centred = kit.text.formats.message(kit.text.write, 12.5, 600, TextAlign::Center, false)?;
    draw_text(dc.ctx, dc.paint_cache, dc.generation, &line, &centred, Rect::from_ltrb(x + 24.0, y + 36.0, box_.right - 24.0, y + 54.0), Color::WHITE)?;
    kit.spots.push((Rect::from_ltrb(x, y, box_.right - 60.0, y + 54.0), Spot::Head));

    // The progress with its waves and the ringed knob.
    let (at, length) = (current_position(media), media.duration);
    let done = if length > 0.0 { (at / length).clamp(0.0, 1.0) as f32 } else { 0.0 };
    let (left, right, base) = (x + 25.0, x + w - 24.0, y + 72.0);
    let knob = left + (right - left) * done;
    fill(dc, Rect::from_ltrb(left, base - 2.5, right, base + 2.5), 2.5, white(0.22))?;
    let ink = colours.accent;
    let time = if media.playing { elapsed } else { 0.0 };
    if knob - left > 12.0 {
        for layer in 0..3 {
            let mut colour = if layer == 2 { blend(ink, Color::WHITE, 0.55) } else { ink };
            colour.a = [0.4, 0.65, 0.55][layer];
            let brush = dc.paint_cache.brush(dc.ctx, dc.generation, colour)?;
            // SAFETY: a wave path built and filled on the live context.
            unsafe {
                let wave = dc.factory.CreatePathGeometry()?;
                let sink = wave.Open()?;
                sink.BeginFigure(Vector2 { X: left, Y: base }, D2D1_FIGURE_BEGIN_FILLED);
                let mut p = left;
                while p <= knob {
                    let along = ((p - left) / (knob - left)).clamp(0.0, 1.0);
                    let envelope = (std::f32::consts::PI * along).sin();
                    let swell = ((f64::from(p) / (13.0 + layer as f64 * 5.0) + time * (2.2 + layer as f64 * 0.8) + layer as f64 * 2.1).sin() * 0.5 + 0.5) as f32;
                    sink.AddLine(Vector2 { X: p, Y: base - 1.0 - envelope * swell * (9.5 - layer as f32 * 2.0) });
                    p += 3.0;
                }
                sink.AddLine(Vector2 { X: knob, Y: base });
                sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                sink.Close()?;
                dc.ctx.FillGeometry(&wave, &brush, None);
            }
        }
    }
    fill(dc, Rect::from_ltrb(left, base - 2.5, (left + 5.0).max(knob), base + 2.5), 2.5, ink)?;
    disc(dc, Point::new(knob, base), 9.0, Color::WHITE)?;
    disc(dc, Point::new(knob, base), 6.5, ink)?;
    kit.spots.push((Rect::from_ltrb(left, base - 11.0, right, base + 11.0), Spot::Seek));
    let leading = kit.text.formats.message(kit.text.write, 10.0, 400, TextAlign::Leading, false)?;
    draw_text(dc.ctx, dc.paint_cache, dc.generation, &clock(at), &leading, Rect::from_ltrb(left + 2.0, y + 81.0, left + 60.0, y + 96.0), white(0.55))?;
    if length > 0.0 {
        let trailing = kit.text.formats.message(kit.text.write, 10.0, 400, TextAlign::Trailing, false)?;
        draw_text(dc.ctx, dc.paint_cache, dc.generation, &clock(length), &trailing, Rect::from_ltrb(right - 60.0, y + 81.0, right + 2.0, y + 96.0), white(0.55))?;
    }

    // Shuffle, previous, play or pause, next, repeat.
    let row = y + 116.0;
    for centre in [118.0, 178.0, 238.0] {
        disc(dc, Point::new(x + centre, row), 21.0, white(0.1))?;
    }
    let key = |kit: &mut Kit<'_, '_>, spot: Spot, centre: f32| {
        kit.spots.push((Rect::from_ltrb(x + centre - 21.0, row - 21.0, x + centre + 21.0, row + 21.0), spot));
    };
    let shuffle = if media.can_shuffle { if media.shuffling { 1.0 } else { 0.75 } } else { 0.35 };
    glyph(dc, kit.glyphs, SHUFFLE, Point::new(x + 68.0, row), 17.0, white(shuffle), false)?;
    key(kit, Spot::Shuffle, 68.0);
    let back = if media.can_previous { 1.0 } else { 0.4 };
    glyph(dc, kit.glyphs, PREVIOUS, Point::new(x + 118.0, row), 15.0, white(back), true)?;
    glyph(dc, kit.glyphs, PREVIOUS_BAR, Point::new(x + 118.0, row), 15.0, white(back), false)?;
    key(kit, Spot::Back, 118.0);
    if media.playing {
        crate::host::fill_round(dc, Rect::from_ltrb(x + 172.0, row - 7.0, x + 176.0, row + 7.0), 1.2, Color::WHITE)?;
        crate::host::fill_round(dc, Rect::from_ltrb(x + 180.0, row - 7.0, x + 184.0, row + 7.0), 1.2, Color::WHITE)?;
    } else {
        glyph(dc, kit.glyphs, PLAY, Point::new(x + 178.0, row), 16.0, Color::WHITE, true)?;
    }
    key(kit, Spot::Play, 178.0);
    let forward = if media.can_next { 1.0 } else { 0.4 };
    glyph(dc, kit.glyphs, NEXT, Point::new(x + 238.0, row), 15.0, white(forward), true)?;
    glyph(dc, kit.glyphs, NEXT_BAR, Point::new(x + 238.0, row), 15.0, white(forward), false)?;
    key(kit, Spot::Forward, 238.0);
    if media.shuffling {
        disc(dc, Point::new(x + 68.0, row + 14.0), 1.8, ink)?;
    }
    // Repeat: a rounded loop with "A" for the list and "1" for the track.
    let cx = x + 289.0;
    let repeating = media.repeat != otb_winrt::media_session::PlaybackRepeat::None;
    let stroke = white(if media.can_repeat { if repeating { 1.0 } else { 0.75 } } else { 0.35 });
    stroke_shape(dc, Rect::from_ltrb(cx - 9.0, row - 6.5, cx + 9.0, row + 6.5), CornerShape::g2(5.0), stroke, 1.6)?;
    let tiny = kit.text.formats.message(kit.text.write, 7.5, 700, TextAlign::Center, false)?;
    let mark = if media.repeat == otb_winrt::media_session::PlaybackRepeat::Track { "1" } else { "A" };
    draw_text(dc.ctx, dc.paint_cache, dc.generation, mark, &tiny, Rect::from_ltrb(cx - 7.0, row - 6.0, cx + 7.0, row + 6.0), stroke)?;
    if repeating {
        disc(dc, Point::new(cx, row + 14.0), 1.8, ink)?;
    }
    kit.spots.push((Rect::from_ltrb(cx - 21.0, row - 21.0, cx + 21.0, row + 21.0), Spot::Repeat));
    Ok(())
}

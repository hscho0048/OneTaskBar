//! The squircle icon theme and the icon editor's per-app rules (`ui/IconShape.cpp`, the C# AppIconTheme /
//! AppIconShape): an icon that is already a squircle stays as it is; square artwork becomes the tile, reaching past
//! the outline; anything else sits on a squircle of its edge colour, or of white (black for a mark that is nearly all
//! white), at 72-100 % of the tile, with the bevel along the rim. A rule from the icon editor (`icon-overrides\
//! icons.json`) applies with or without the option.
//!
//! It works on decoded pixels on the icon worker (a WIC bitmap render target, no GPU): the dock, Start, search and the
//! other icon users ask for a themed picture through [`theme_key`], and [`generation`] tells them when the option or
//! the rules changed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
    D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D1_BEZIER_SEGMENT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, D2D1_LAYER_OPTIONS_NONE,
    D2D1_LAYER_PARAMETERS, D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_RENDER_TARGET_PROPERTIES, D2D1CreateFactory,
    ID2D1DeviceContext, ID2D1Factory, ID2D1PathGeometry, ID2D1RenderTarget,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource, IWICImagingFactory, WICBitmapCacheOnLoad,
    WICBitmapInterpolationModeFant,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows_numerics::{Matrix3x2, Vector2};

use crate::icons::DecodedIcon;

static SQUIRCLE: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU32 = AtomicU32::new(0);
static RULES: Mutex<Option<Arc<HashMap<String, Rule>>>> = Mutex::new(None);

/// The "스퀘어클 앱 아이콘" option, as the app read it from settings.json.
pub fn set_squircle(on: bool) {
    if SQUIRCLE.swap(on, Ordering::AcqRel) != on {
        GENERATION.fetch_add(1, Ordering::AcqRel);
    }
}

/// The saved rules are read again (after the icon editor saved one).
pub fn reload_rules() {
    *RULES.lock().unwrap_or_else(PoisonError::into_inner) = None;
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// Changes whenever a themed picture may look different: kept pictures from an older one are asked for again.
pub fn generation() -> u32 {
    GENERATION.load(Ordering::Acquire)
}

/// `IconKey::theme` for `source`: who the icon is (the AppID of a `shell:AppsFolder` entry, else the file), lowered,
/// after whether the option is on (`Icons::Get`'s `who`).
pub fn theme_key(source: &str) -> String {
    let who = source.strip_prefix("shell:AppsFolder\\").unwrap_or(source).to_lowercase();
    format!("{}{who}", if SQUIRCLE.load(Ordering::Acquire) { 's' } else { 'p' })
}

/// The editor's rule: 0 automatic, 1 the original, 2 a tile of the original, 3 a tile of an own image, 4 the own
/// image as it is; the tile's colour (the artwork's without one) and how much of the tile the picture takes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Choice {
    pub mode: i32,
    pub colour: Option<[f32; 4]>,
    pub percent: i32,
}

impl Default for Choice {
    fn default() -> Self {
        Self { mode: 0, colour: None, percent: 72 }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Rule {
    choice: Choice,
    image: Option<PathBuf>,
}

/// `#RRGGBB` or `#AARRGGBB`.
pub fn parse_colour(text: &str) -> Option<[f32; 4]> {
    let digits = text.strip_prefix('#')?;
    if !(digits.len() == 6 || digits.len() == 8) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(digits, 16).ok()?;
    let a = if digits.len() == 8 { ((value >> 24) & 255) as f32 / 255.0 } else { 1.0 };
    Some([((value >> 16) & 255) as f32 / 255.0, ((value >> 8) & 255) as f32 / 255.0, (value & 255) as f32 / 255.0, a])
}

/// Only the editor's own files: 64 lowercase hex digits and `.png` (AppIconOverrides.Image), §6.1 #4.
pub fn valid_image_name(name: &str) -> bool {
    name.len() == 68 && name.ends_with(".png") && name.as_bytes()[..64].iter().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

/// The folder of the editor's store: `<data>\icon-overrides`.
pub fn folder() -> PathBuf {
    otb_storage::DataStore::from_env().data_dir().join("icon-overrides")
}

fn parse_rules(text: &str, folder: &Path) -> HashMap<String, Rule> {
    let mut rules = HashMap::new();
    let Ok(serde_json::Value::Array(rows)) = serde_json::from_str::<serde_json::Value>(text) else {
        return rules;
    };
    for row in rows {
        let identity = row.get("Identity").and_then(|v| v.as_str()).unwrap_or_default();
        if identity.is_empty() {
            continue;
        }
        let number = |key: &str, fallback: f64| row.get(key).and_then(serde_json::Value::as_f64).unwrap_or(fallback);
        let choice = Choice {
            mode: (number("Mode", 0.0) as i32).clamp(0, 4),
            colour: row.get("Color").and_then(|v| v.as_str()).and_then(parse_colour),
            percent: (number("ArtworkPercent", 100.0) as i32).clamp(40, 100),
        };
        let image = row.get("ImageName").and_then(|v| v.as_str()).filter(|n| valid_image_name(n)).map(|n| folder.join(n));
        rules.insert(identity.to_lowercase(), Rule { choice, image });
    }
    rules
}

fn rules() -> Arc<HashMap<String, Rule>> {
    let mut held = RULES.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(held.get_or_insert_with(|| {
        let folder = folder();
        let text = std::fs::read_to_string(folder.join("icons.json")).unwrap_or_default();
        Arc::new(parse_rules(&text, &folder))
    }))
}

/// The editor's saved choice for `identity` (any case), if any, with its image's file.
pub fn saved_choice(identity: &str) -> Option<(Choice, Option<PathBuf>)> {
    rules().get(&identity.to_lowercase()).map(|r| (r.choice, r.image.clone()))
}

// --- Analysis of a 64 x 64 straight-alpha sample ---

const SAMPLE: usize = 64;
const SQUIRCLE_EXPONENT: f64 = 2.8;

fn alpha(data: &[u8], x: i32, y: i32) -> i32 {
    i32::from(data[(y as usize * SAMPLE + x as usize) * 4 + 3])
}

#[derive(Debug, Default, Clone, PartialEq)]
struct Analysis {
    squircle: bool,
    full_artwork: bool,
    edge: Option<[f32; 4]>,
    /// In sample pixels: left, top, right, bottom.
    filled: Option<[f32; 4]>,
}

fn bounds(data: &[u8], threshold: i32) -> Option<(i32, i32, i32, i32, i32)> {
    let (mut left, mut top, mut right, mut bottom, mut solid) = (64, 64, -1, -1, 0);
    for y in 0..64 {
        for x in 0..64 {
            if alpha(data, x, y) < threshold {
                continue;
            }
            solid += 1;
            (left, right, top, bottom) = (left.min(x), right.max(x), top.min(y), bottom.max(y));
        }
    }
    (right >= left).then_some((left, top, right - left + 1, bottom - top + 1, solid))
}

fn squarish(w: i32, h: i32) -> bool {
    w >= 16 && h >= 16 && f64::from((w - h).abs()) <= f64::from(w.max(h)) * 0.12
}

fn filled_box(data: &[u8]) -> Option<[f32; 4]> {
    let (left, top, w, h, solid) = bounds(data, 112)?;
    if !squarish(w, h) || f64::from(solid) / f64::from(w * h) < 0.86 {
        return None;
    }
    Some([left as f32, top as f32, (left + w) as f32, (top + h) as f32])
}

/// How far the outline stays inside its bounds along the four diagonals, as a share of the width (ours ~ .11).
const CORNER_DEPTH: f64 = 0.097;

fn corner_depth(data: &[u8], left: i32, top: i32, w: i32, h: i32) -> f64 {
    let mut total = 0.0;
    for dx in [1, -1] {
        for dy in [1, -1] {
            let (x, y) = (if dx > 0 { left } else { left + w - 1 }, if dy > 0 { top } else { top + h - 1 });
            for k in 0..w.min(h) / 2 {
                let a = alpha(data, x + dx * k, y + dy * k);
                total += 1.0 - f64::from(a) / 255.0;
                if a >= 250 {
                    break;
                }
            }
        }
    }
    total / 4.0 / f64::from(w)
}

fn detect_squircle(data: &[u8]) -> bool {
    let Some((left, top, w, h, _)) = bounds(data, 112) else { return false };
    let (right, bottom) = (left + w - 1, top + h - 1);
    if !squarish(w, h) {
        return false;
    }
    let mut solid = 0;
    for y in top..=bottom {
        for x in left..=right {
            if alpha(data, x, y) > 112 {
                solid += 1;
            }
        }
    }
    // A circle covers about 79 % of its bounds; a continuous-corner tile more.
    if f64::from(solid) / f64::from(w * h) < 0.855 {
        return false;
    }
    let corners = [(left + 1, top + 1), (left + 1, bottom - 1), (right - 1, top + 1), (right - 1, bottom - 1)]
        .iter()
        .filter(|&&(x, y)| alpha(data, x, y) > 112)
        .count();
    if corners > 1 {
        return false;
    }
    // The bowed sides: the boundary is about 9 % inset at 1/8 height.
    let probe = top + (((h - 1) as f64 * 0.125).round() as i32).max(1);
    let mut edge = left;
    while edge <= right && alpha(data, edge, probe) < 112 {
        edge += 1;
    }
    let inset_share = f64::from(edge - left) / f64::from(w);
    if !(0.045..=0.135).contains(&inset_share) {
        return false;
    }
    let inset = ((f64::from(w) * 0.13).round() as i32).max(1);
    for y in [top + (f64::from(h) * 0.12) as i32, bottom - (f64::from(h) * 0.12) as i32] {
        if alpha(data, left + inset, y) < 112 || alpha(data, right - inset, y) < 112 {
            return false;
        }
    }
    for x in [left + (f64::from(w) * 0.12) as i32, right - (f64::from(w) * 0.12) as i32] {
        if alpha(data, x, top + inset) < 112 || alpha(data, x, bottom - inset) < 112 {
            return false;
        }
    }
    corner_depth(data, left, top, w, h) >= CORNER_DEPTH
}

fn analyze(data: &[u8]) -> Analysis {
    let mut value = Analysis { squircle: detect_squircle(data), ..Default::default() };
    let (mut opaque, mut edges, mut best) = (0, 0, 0usize);
    let mut count = vec![[0u32; 4]; 512];
    for y in 0..64 {
        for x in 0..64 {
            let at = (y as usize * SAMPLE + x as usize) * 4;
            if data[at + 3] < 224 {
                continue;
            }
            opaque += 1;
            let boundary = x < 2 || y < 2 || x > 61 || y > 61 || alpha(data, x - 2, y) < 224 || alpha(data, x + 2, y) < 224 || alpha(data, x, y - 2) < 224 || alpha(data, x, y + 2) < 224;
            if !boundary {
                continue;
            }
            let bucket = usize::from(data[at + 2] >> 5) * 64 + usize::from(data[at + 1] >> 5) * 8 + usize::from(data[at] >> 5);
            let c = &mut count[bucket];
            c[0] += 1;
            c[1] += u32::from(data[at + 2]);
            c[2] += u32::from(data[at + 1]);
            c[3] += u32::from(data[at]);
            edges += 1;
            if count[bucket][0] > count[best][0] {
                best = bucket;
            }
        }
    }
    value.filled = filled_box(data);
    let top = count[best];
    if (f64::from(opaque) > 4096.0 * 0.68 || value.filled.is_some()) && edges > 0 && f64::from(top[0]) > f64::from(edges) * 0.35 {
        let mean = |sum: u32| (sum / top[0]) as f32 / 255.0;
        value.edge = Some([mean(top[1]), mean(top[2]), mean(top[3]), 1.0]);
    }
    value.full_artwork = f64::from(opaque) > 4096.0 * 0.96;
    value
}

/// Artwork that is not a filled shape sits on white; a mark that is nearly all white gets black.
fn background(data: &[u8]) -> [f32; 4] {
    let (mut visible, mut contrasting) = (0, 0);
    for p in data.chunks_exact(4) {
        if p[3] < 112 {
            continue;
        }
        visible += 1;
        let light = (f64::from(p[2]) * 0.213 + f64::from(p[1]) * 0.715 + f64::from(p[0]) * 0.072) / 255.0;
        if light < 0.8 {
            contrasting += 1;
        }
    }
    if visible > 0 && f64::from(contrasting) < f64::from(visible) * 0.06 { [0.0, 0.0, 0.0, 1.0] } else { [1.0, 1.0, 1.0, 1.0] }
}

fn leaf(identity: &str) -> &str {
    identity.rsplit(['\\', '/']).next().unwrap_or(identity)
}

/// CompactArtwork: Microsoft's own apps and a few system tools keep the larger artwork.
fn compact(identity: &str) -> bool {
    let id = identity.to_lowercase();
    if id.starts_with("microsoft.") || id.starts_with("microsoftcorporationii.") {
        return false;
    }
    !["explorer.exe", "notepad.exe", "mspaint.exe", "calc.exe", "control.exe", "taskmgr.exe", "powershell.exe", "cmd.exe"].contains(&leaf(&id))
}

fn spotify(identity: &str) -> bool {
    let id = identity.to_lowercase();
    id.starts_with("spotifyab.spotifymusic_") || id == "spotify" || leaf(&id) == "spotify.exe"
}

// --- Drawing ---

fn wic() -> windows::core::Result<IWICImagingFactory> {
    // SAFETY: plain COM creation on the caller's apartment.
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

fn source_of(wic: &IWICImagingFactory, icon: &DecodedIcon) -> windows::core::Result<IWICBitmapSource> {
    // SAFETY: the buffer holds width * height premultiplied BGRA pixels; WIC copies it.
    let bitmap = unsafe { wic.CreateBitmapFromMemory(icon.width, icon.height, &GUID_WICPixelFormat32bppPBGRA, icon.width * 4, &icon.bgra)? };
    windows::core::Interface::cast(&bitmap)
}

fn pixels_of(source: &IWICBitmapSource) -> windows::core::Result<DecodedIcon> {
    let (mut width, mut height) = (0, 0);
    // SAFETY: the buffer is sized to stride * height.
    unsafe {
        source.GetSize(&mut width, &mut height)?;
        let mut bgra = vec![0u8; (width * height * 4) as usize];
        source.CopyPixels(std::ptr::null(), width * 4, &mut bgra)?;
        Ok(DecodedIcon { width, height, bgra })
    }
}

/// `icon` scaled to fit a `size` square (Fant), centred, premultiplied; transparent where it does not reach.
pub fn fit(icon: &DecodedIcon, size: u32) -> DecodedIcon {
    let mut out = DecodedIcon { width: size, height: size, bgra: vec![0u8; (size * size * 4) as usize] };
    let (w, h) = (icon.width.max(1), icon.height.max(1));
    let scale = f64::from(size) / f64::from(w.max(h));
    let (sw, sh) = (((f64::from(w) * scale).round() as u32).clamp(1, size), ((f64::from(h) * scale).round() as u32).clamp(1, size));
    let scaled = if (sw, sh) == (icon.width, icon.height) {
        Ok(icon.clone())
    } else {
        (|| -> windows::core::Result<DecodedIcon> {
            let wic = wic()?;
            let source = source_of(&wic, icon)?;
            // SAFETY: WIC objects on this thread.
            let scaler = unsafe {
                let scaler = wic.CreateBitmapScaler()?;
                scaler.Initialize(&source, sw, sh, WICBitmapInterpolationModeFant)?;
                scaler
            };
            pixels_of(&windows::core::Interface::cast(&scaler)?)
        })()
    };
    let Ok(scaled) = scaled else { return out };
    let (left, top) = ((size - scaled.width) / 2, (size - scaled.height) / 2);
    for y in 0..scaled.height {
        let from = (y * scaled.width * 4) as usize;
        let to = (((top + y) * size + left) * 4) as usize;
        out.bgra[to..to + (scaled.width * 4) as usize].copy_from_slice(&scaled.bgra[from..from + (scaled.width * 4) as usize]);
    }
    out
}

/// The icon scaled to fit 64 x 64 (Fant, as WPF's high-quality downscale), centred, straight alpha.
fn sample(icon: &DecodedIcon) -> Vec<u8> {
    let mut data = fit(icon, SAMPLE as u32).bgra;
    for p in data.chunks_exact_mut(4) {
        let a = u32::from(p[3]);
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = (u32::from(*c) * 255 / a).min(255) as u8;
            }
        }
    }
    data
}

fn point(index: i32, count: i32) -> Vector2 {
    let angle = f64::from(index) * std::f64::consts::PI * 2.0 / f64::from(count);
    let (x, y, power) = (angle.sin(), -angle.cos(), 2.0 / SQUIRCLE_EXPONENT);
    let signed = |v: f64| if v.abs() < 1e-12 { 0.0 } else { v.signum() * v.abs().powf(power) };
    Vector2 { X: (50.0 + 50.0 * signed(x)) as f32, Y: (50.0 + 50.0 * signed(y)) as f32 }
}

/// The squircle outline in `box_` (the C# SquircleGeometry: 96 cubic Béziers through the superellipse, n = 2.8).
fn outline(factory: &ID2D1Factory, b: D2D_RECT_F) -> windows::core::Result<ID2D1PathGeometry> {
    let (sx, sy) = ((b.right - b.left) / 100.0, (b.bottom - b.top) / 100.0);
    let map = |p: Vector2| Vector2 { X: b.left + p.X * sx, Y: b.top + p.Y * sy };
    // SAFETY: a path built and closed on this thread.
    unsafe {
        let path = factory.CreatePathGeometry()?;
        let sink = path.Open()?;
        const COUNT: i32 = 96;
        sink.BeginFigure(map(point(0, COUNT)), D2D1_FIGURE_BEGIN_FILLED);
        for i in 0..COUNT {
            let (previous, start, end, next) = (point(i - 1, COUNT), point(i, COUNT), point(i + 1, COUNT), point(i + 2, COUNT));
            let first = Vector2 { X: start.X + (end.X - previous.X) / 6.0, Y: start.Y + (end.Y - previous.Y) / 6.0 };
            let second = Vector2 { X: end.X - (next.X - start.X) / 6.0, Y: end.Y - (next.Y - start.Y) / 6.0 };
            sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: map(first), point2: map(second), point3: map(end) });
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        Ok(path)
    }
}

fn colour([r, g, b, a]: [f32; 4]) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

/// `source` in a squircle tile of `tint` at `pixels`; `image` is where the artwork goes in the 100-unit drawing
/// (the squircle at 2..98, stretched over the whole icon as the WPF Image does), with the bevel along the rim.
fn render_tile(source: &DecodedIcon, pixels: u32, tint: [f32; 4], image: D2D_RECT_F) -> windows::core::Result<DecodedIcon> {
    let wic = wic()?;
    // SAFETY: a single-threaded factory and a WIC render target used only on this thread.
    unsafe {
        let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let target = wic.CreateBitmap(pixels, pixels, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let draw: ID2D1RenderTarget = factory.CreateWicBitmapRenderTarget(&target, &props)?;
        let art = draw.CreateBitmap(
            D2D_SIZE_U { width: source.width, height: source.height },
            Some(source.bgra.as_ptr().cast()),
            source.width * 4,
            &D2D1_BITMAP_PROPERTIES { pixelFormat: props.pixelFormat, dpiX: 96.0, dpiY: 96.0 },
        )?;
        let shape = outline(&factory, D2D_RECT_F { left: 2.0, top: 2.0, right: 98.0, bottom: 98.0 })?;
        let unit = pixels as f32 / 96.0;
        draw.BeginDraw();
        draw.Clear(Some(&D2D1_COLOR_F::default()));
        draw.SetTransform(&(Matrix3x2::translation(-2.0, -2.0) * Matrix3x2 { M11: unit, M12: 0.0, M21: 0.0, M22: unit, M31: 0.0, M32: 0.0 }));
        let fill = draw.CreateSolidColorBrush(&colour(tint), None)?;
        draw.FillGeometry(&shape, &fill, None);
        let layer = draw.CreateLayer(None)?;
        let infinite = D2D_RECT_F { left: -1e7, top: -1e7, right: 1e7, bottom: 1e7 };
        let parameters = D2D1_LAYER_PARAMETERS {
            contentBounds: infinite,
            geometricMask: std::mem::ManuallyDrop::new(Some(windows::core::Interface::cast(&shape)?)),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(),
            opacity: 1.0,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS_NONE,
        };
        draw.PushLayer(&parameters, &layer);
        drop(std::mem::ManuallyDrop::into_inner(parameters.geometricMask));
        match windows::core::Interface::cast::<ID2D1DeviceContext>(&draw) {
            Ok(context) => context.DrawBitmap(&art, Some(&image), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None),
            Err(_) => draw.DrawBitmap(&art, Some(&image), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None),
        }
        // The bevel: three widening strokes, light along the top and shade along the bottom, inside the outline.
        for (width, light, shade) in [(11.0, 0.10f32, 0.06f32), (6.5, 0.16, 0.10), (3.0, 0.26, 0.16)] {
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: (light * 2.2).min(1.0) } },
                D2D1_GRADIENT_STOP { position: 0.35, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: light * 0.5 } },
                D2D1_GRADIENT_STOP { position: 0.55, color: D2D1_COLOR_F::default() },
                D2D1_GRADIENT_STOP { position: 1.0, color: D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: shade } },
            ];
            let Ok(collection) = draw.CreateGradientStopCollection(&stops, Default::default(), Default::default()) else { continue };
            let line = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 { X: 2.0 + 96.0 * 0.3, Y: 2.0 },
                endPoint: Vector2 { X: 2.0 + 96.0 * 0.7, Y: 98.0 },
            };
            if let Ok(rim) = draw.CreateLinearGradientBrush(&line, None, &collection) {
                draw.DrawGeometry(&shape, &rim, width, None);
            }
        }
        draw.PopLayer();
        draw.SetTransform(&Matrix3x2::identity());
        draw.EndDraw(None, None)?;
        drop(draw);
        pixels_of(&windows::core::Interface::cast(&target)?)
    }
}

fn size_of_icon(icon: &DecodedIcon) -> (f32, f32) {
    (if icon.width == 0 { 100.0 } else { icon.width as f32 }, if icon.height == 0 { 100.0 } else { icon.height as f32 })
}

/// AppIconShape.Tile: the artwork at `percent` of the tile, centred, on `tint` (or the artwork's background).
fn tile(source: &DecodedIcon, pixels: u32, tint: Option<[f32; 4]>, percent: i32) -> Option<DecodedIcon> {
    let colour = tint.unwrap_or_else(|| background(&sample(source)));
    let (w, h) = size_of_icon(source);
    let scale = 96.0 * percent.clamp(40, 100) as f32 / 100.0 / w.max(h);
    let (w, h) = (w * scale, h * scale);
    render_tile(source, pixels, colour, D2D_RECT_F { left: 50.0 - w / 2.0, top: 50.0 - h / 2.0, right: 50.0 + w / 2.0, bottom: 50.0 + h / 2.0 }).ok()
}

/// AppIconShape.Automatic.
fn automatic(source: &DecodedIcon, pixels: u32, compact: bool, analysis: &Analysis, data: &[u8]) -> Option<DecodedIcon> {
    if let Some([left, top, right, bottom]) = analysis.filled {
        // Filled: the square artwork becomes the tile and reaches 4 % past the outline.
        let reach = 96.0 * 1.04;
        let (w, h) = size_of_icon(source);
        let (bw, bh) = (right - left, bottom - top);
        let sample = 64.0 / w.max(h);
        let scale = reach / bw.min(bh);
        let (drawn_w, drawn_h) = (w * sample * scale, h * sample * scale);
        let x = 50.0 + ((64.0 - w * sample) / 2.0 - (left + bw / 2.0)) * scale;
        let y = 50.0 + ((64.0 - h * sample) / 2.0 - (top + bh / 2.0)) * scale;
        let tint = analysis.edge.unwrap_or_else(|| background(data));
        return render_tile(source, pixels, tint, D2D_RECT_F { left: x, top: y, right: x + drawn_w, bottom: y + drawn_h }).ok();
    }
    if analysis.edge.is_some() {
        return tile(source, pixels, analysis.edge, if compact { 92 } else { 100 });
    }
    let percent = match (analysis.full_artwork, compact) {
        (true, true) => 92,
        (true, false) => 100,
        (false, true) => 72,
        (false, false) => 78,
    };
    tile(source, pixels, None, percent)
}

/// AppIconTheme.Preview for one choice: the picture to show, `None` when there is nothing to draw. A failed tile
/// falls back to the plain picture.
pub fn apply(original: Option<&DecodedIcon>, pixels: u32, identity: &str, choice: Choice, custom: Option<&DecodedIcon>, squircle: bool) -> Option<DecodedIcon> {
    if choice.mode >= 3
        && let Some(custom) = custom
    {
        if choice.mode == 4 {
            return Some(custom.clone());
        }
        return tile(custom, pixels, choice.colour, choice.percent).or_else(|| Some(custom.clone()));
    }
    let original = original?;
    // Tiles of the original, saved or automatic, need the option (the editor says so when saving).
    if choice.mode == 1 || !squircle {
        return Some(original.clone());
    }
    if choice.mode == 2 {
        return tile(original, pixels, choice.colour, choice.percent).or_else(|| Some(original.clone()));
    }
    let data = sample(original);
    let analysis = analyze(&data);
    if analysis.squircle {
        return Some(original.clone());
    }
    let themed = if spotify(identity) { tile(original, pixels, Some([0.0, 0.0, 0.0, 1.0]), 72) } else { automatic(original, pixels, compact(identity), &analysis, &data) };
    themed.or_else(|| Some(original.clone()))
}

/// The cap on an own image (§6.1 #4): checked on the file and the frame's header before the pixels are decoded.
pub const MAX_IMAGE_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_IMAGE_SIDE: u32 = 8192;

/// An image file as pixels, at most `fit` pixels on its longer side (Fant); `None` past the caps or unreadable.
pub fn load_image(path: &Path, fit: u32) -> Option<DecodedIcon> {
    use windows::Win32::Graphics::Imaging::{WICBitmapDitherTypeNone, WICBitmapPaletteTypeMedianCut, WICDecodeMetadataCacheOnDemand};
    use windows::Win32::Foundation::GENERIC_READ;
    if std::fs::metadata(path).ok()?.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let wic = wic().ok()?;
    // SAFETY: WIC objects on this thread; the size is read from the frame before anything is decoded.
    unsafe {
        let decoder = wic.CreateDecoderFromFilename(&windows::core::HSTRING::from(path.as_os_str()), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand).ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE {
            return None;
        }
        let converter = wic.CreateFormatConverter().ok()?;
        converter.Initialize(&frame, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut).ok()?;
        let scale = (fit as f32 / w.max(h) as f32).min(1.0);
        let (sw, sh) = (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
        let scaler = wic.CreateBitmapScaler().ok()?;
        scaler.Initialize(&converter, sw, sh, WICBitmapInterpolationModeFant).ok()?;
        pixels_of(&windows::core::Interface::cast(&scaler).ok()?).ok()
    }
}

/// The editor's file for `identity`'s own image: the SHA-256 of the identity (UTF-8) in lowercase hex, `.png`
/// (AppIconOverrides).
pub fn image_file_name(identity: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(identity.as_bytes());
    let mut name: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    name.push_str(".png");
    name
}

/// A PNG of premultiplied pixels (stored straight, as WIC's PNG encoder wants).
pub fn png(icon: &DecodedIcon) -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Imaging::{GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, WICBitmapEncoderNoCache, WICBitmapPaletteTypeCustom};
    use windows::Win32::System::Com::{STATFLAG_NONAME, STREAM_SEEK_SET};
    let wic = wic().ok()?;
    let source = source_of(&wic, icon).ok()?;
    // SAFETY: WIC objects and a memory stream on this thread; the read is sized from the stream's own length.
    unsafe {
        let straight = wic.CreateFormatConverter().ok()?;
        straight.Initialize(&source, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom).ok()?;
        let stream = windows::Win32::UI::Shell::SHCreateMemStream(None)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null()).ok()?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache).ok()?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut()).ok()?;
        let frame = frame?;
        frame.Initialize(None).ok()?;
        frame.SetSize(icon.width, icon.height).ok()?;
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format).ok()?;
        frame.WriteSource(&straight, std::ptr::null()).ok()?;
        frame.Commit().ok()?;
        encoder.Commit().ok()?;
        let mut stat = Default::default();
        stream.Stat(&mut stat, STATFLAG_NONAME).ok()?;
        stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
        let mut bytes = vec![0u8; usize::try_from(stat.cbSize).ok()?];
        let mut read = 0u32;
        stream.Read(bytes.as_mut_ptr().cast(), bytes.len() as u32, Some(&mut read)).ok().ok()?;
        bytes.truncate(read as usize);
        Some(bytes)
    }
}

/// The sizes of an exported icon file.
pub const ICO_SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 128, 256];

/// An .ico holding PNG images (`IconStudio::Export`): `(side, png)` each.
pub fn ico(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (side, png) in images {
        let side = if *side >= 256 { 0 } else { *side as u8 };
        out.extend_from_slice(&[side, side, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(png.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for (_, png) in images {
        out.extend_from_slice(png);
    }
    out
}

/// `Icons::Get`'s theme step for a decoded shell icon: `theme` is [`theme_key`]'s value.
pub fn themed(icon: DecodedIcon, pixels: u32, theme: &str) -> DecodedIcon {
    let Some(squircle) = theme.chars().next().map(|c| c == 's') else { return icon };
    let identity = &theme[1..];
    let (choice, custom) = match saved_choice(identity) {
        Some((choice, image)) => {
            let custom = if choice.mode >= 3 { image.and_then(|path| load_image(&path, 512)) } else { None };
            (choice, custom)
        }
        None => (Choice { percent: 100, ..Default::default() }, None),
    };
    apply(Some(&icon), pixels, identity, choice, custom.as_ref(), squircle).unwrap_or(icon)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(fill: impl Fn(i32, i32) -> Option<[u8; 4]>) -> Vec<u8> {
        let mut data = vec![0u8; 64 * 64 * 4];
        for y in 0..64 {
            for x in 0..64 {
                if let Some(p) = fill(x, y) {
                    data[((y * 64 + x) * 4) as usize..][..4].copy_from_slice(&p);
                }
            }
        }
        data
    }

    #[test]
    fn filled_squares_tile_and_circles_do_not() {
        // An opaque square of one colour: filled, edge colour found, not a squircle (sharp corners).
        let red = square(|x, y| ((4..60).contains(&x) && (4..60).contains(&y)).then_some([0, 0, 255, 255]));
        let a = analyze(&red);
        assert!(a.filled.is_some() && !a.squircle);
        let edge = a.edge.expect("edge");
        assert!(edge[0] > 0.9 && edge[2] < 0.1);
        // A disc covers ~79 %: neither a filled box nor a squircle.
        let disc = square(|x, y| (((x - 32) * (x - 32) + (y - 32) * (y - 32)) < 28 * 28).then_some([0, 0, 0, 255]));
        let d = analyze(&disc);
        assert!(d.filled.is_none() && !d.squircle);
        // A white mark gets black behind it; a dark one white.
        assert_eq!(background(&square(|x, y| (x == y).then_some([255, 255, 255, 255]))), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(background(&disc), [1.0, 1.0, 1.0, 1.0]);
    }

    #[test]
    fn a_superellipse_is_recognised_as_a_squircle() {
        let shape = square(|x, y| {
            let (u, v) = (((f64::from(x) + 0.5) - 32.0) / 30.0, ((f64::from(y) + 0.5) - 32.0) / 30.0);
            (u.abs().powf(SQUIRCLE_EXPONENT) + v.abs().powf(SQUIRCLE_EXPONENT) <= 1.0).then_some([200, 100, 50, 255])
        });
        assert!(detect_squircle(&shape));
    }

    #[test]
    fn rules_keep_only_the_editors_own_images_and_their_bounds() {
        let good = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef.png";
        let text = format!(
            r##"[{{"Identity":"Spotify.exe","Mode":9,"ArtworkPercent":10,"Color":"#FF0000","ImageName":"{good}"}},{{"Identity":"x","Mode":3,"ImageName":"..\\..\\evil.png"}},{{"Identity":"","Mode":1}}]"##
        );
        let rules = parse_rules(&text, Path::new(r"C:\d"));
        assert_eq!(rules.len(), 2);
        let s = &rules["spotify.exe"];
        assert_eq!((s.choice.mode, s.choice.percent), (4, 40));
        assert_eq!(s.choice.colour, Some([1.0, 0.0, 0.0, 1.0]));
        assert!(s.image.as_ref().is_some_and(|p| p.ends_with(good)));
        assert!(rules["x"].image.is_none());
        assert!(!valid_image_name(&good.to_uppercase()) && !valid_image_name("a.png"));
        assert!(spotify(r"C:\Apps\Spotify.exe") && !compact("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App") && compact("whale.exe"));
    }

    #[test]
    fn ico_directory_points_at_each_png() {
        let file = ico(&[(16, vec![1, 2, 3]), (256, vec![4, 5])]);
        assert_eq!(&file[..6], &[0, 0, 1, 0, 2, 0]);
        // The 256 entry stores 0 as its side; the second image starts after the header, the directory and the first.
        assert_eq!(file[6 + 16], 0);
        assert_eq!(u32::from_le_bytes(file[6 + 16 + 12..6 + 16 + 16].try_into().expect("4")), 6 + 32 + 3);
        assert_eq!(&file[file.len() - 5..], &[1, 2, 3, 4, 5]);
        assert_eq!(image_file_name("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad.png");
        assert!(valid_image_name(&image_file_name("Spotify.exe")));
    }

    #[test]
    fn a_tile_is_drawn_at_the_asked_size() {
        // SAFETY: COM for WIC on this test thread.
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        let icon = DecodedIcon { width: 32, height: 32, bgra: [0u8, 0, 255, 255].repeat(32 * 32) };
        let out = apply(Some(&icon), 64, "app.exe", Choice { mode: 2, colour: Some([1.0, 1.0, 1.0, 1.0]), percent: 72 }, None, true).expect("tile");
        assert_eq!((out.width, out.height), (64, 64));
        // The corner is outside the squircle (clear), the centre is the red artwork.
        assert_eq!(out.bgra[3], 0);
        let centre = ((32 * 64 + 32) * 4) as usize;
        assert!(out.bgra[centre + 2] > 200 && out.bgra[centre] < 50);
        // It encodes as a PNG that reads back at its size.
        let bytes = png(&out).expect("png");
        assert_eq!(&bytes[1..4], b"PNG");
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("t.png");
        std::fs::write(&file, &bytes).expect("written");
        let back = load_image(&file, 512).expect("read");
        assert_eq!((back.width, back.height), (64, 64));
        // The option off and no rule: the original, untouched.
        assert_eq!(apply(Some(&icon), 64, "app.exe", Choice::default(), None, false), Some(icon));
    }
}

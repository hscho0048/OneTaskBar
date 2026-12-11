//! A widget drawn whole off screen (the card, then the tile scaled into it, `WidgetPresent.cpp` Paint): what the
//! window shows, and the pictures `--panel-probe` / `otb-qa widget-pictures` save.

use otb_core::Rect;
use otb_theme::GlyphPathCache;
use otb_widgets::text::TextFormatCache;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Graphics::Direct2D::ID2D1Factory1;
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows::core::Result as WinResult;

use crate::card::CardLook;
use crate::host::Canvas;
use crate::scheme::TileScheme;
use crate::tile_paint::{Spot, TilePainter};
use crate::tiles::WidgetTile;

/// What drawing a widget needs besides its tile: the factories and the text and glyph caches.
pub struct Kit {
    pub factory: ID2D1Factory1,
    pub write: IDWriteFactory,
    pub formats: TextFormatCache,
    pub glyphs: GlyphPathCache,
}

impl Kit {
    pub fn new() -> WinResult<Self> {
        use windows::Win32::Graphics::Direct2D::{D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1CreateFactory};
        use windows::Win32::Graphics::DirectWrite::{DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory};
        // SAFETY: plain factory creation.
        let (factory, write) = unsafe { (D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?, DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?) };
        let formats = TextFormatCache::new(&write);
        Ok(Self { factory, write, formats, glyphs: GlyphPathCache::default() })
    }
}

/// How a widget is drawn now: its look, its colours, and the wallpaper piece behind it.
pub struct Look<'a> {
    pub card: CardLook,
    pub tint: TileScheme,
    pub colours: Option<(u32, u32)>,
    pub bare: bool,
    pub dark_theme: bool,
    /// The widget's blur cache (`Canvas::blurred`).
    pub backdrop: Option<&'a windows::Win32::Graphics::Direct2D::ID2D1Bitmap>,
}

/// Draws `tile` on its card into `canvas` (`w` x `h` DIPs at `scale`); returns where the tile lies (x, y, scale) and
/// its spots.
pub fn paint(kit: &mut Kit, canvas: &mut Canvas, tile: &mut WidgetTile, look: Look<'_>, scale: f32, now: &SYSTEMTIME) -> WinResult<((f32, f32, f32), Vec<Spot>)> {
    let Rect { right: w, bottom: h, .. } = canvas.rect(scale);
    // `DesktopWidgetView.Shape`: a pill for one-row wide tiles, else radius 28.
    let radius = if tile.pill() { w.min(h) / 2.0 } else { 28.0 };
    let navy = look.colours.is_none() && look.card.glass && tile.family == "weather" && !look.bare;
    let scheme = if look.colours.is_some() {
        TileScheme::coloured()
    } else if navy {
        TileScheme::navy()
    } else {
        look.tint
    };
    // The tile, scaled uniformly into the card inside its 1 px border (a Viewbox).
    let inside = ((w - 2.0) / tile.width()).min((h - 2.0) / tile.height());
    let (tx, ty) = ((w - tile.width() * inside) / 2.0, (h - tile.height() * inside) / 2.0);
    let mut spots = Vec::new();
    let Kit { factory: _, write, formats, glyphs } = kit;
    canvas.draw(|dc| {
        use windows::Win32::Graphics::Direct2D::{D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1};
        use windows::core::Interface;
        // The card's shape clips everything drawn on it.
        let whole = windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: 0.0, top: 0.0, right: w, bottom: h };
        // SAFETY: a rounded clip pushed here and popped below on the same context.
        unsafe {
            // Continuous (G2) corners, as the card itself.
            let shape = otb_theme::build_contour(Rect::from_ltrb(0.0, 0.0, w, h), otb_theme::CornerShape::g2(radius)).to_d2d_geometry(dc.factory)?;
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: whole,
                geometricMask: std::mem::ManuallyDrop::new(Some(shape.cast()?)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: windows_numerics::Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            dc.ctx.PushLayer(&params, None);
            drop(std::mem::ManuallyDrop::into_inner(params.geometricMask));
        }
        let drawn = crate::card::draw(dc, (w, h), radius, &look.card, &look.tint, look.colours, navy, look.bare, look.backdrop, look.dark_theme).and_then(|()| {
            let mut p = TilePainter { dc: &mut *dc, write: &*write, formats: &mut *formats, glyphs: &mut *glyphs, spots: &mut spots };
            p.placed(tx, ty, inside, |p| tile.draw(p, &scheme, now))
        });
        // SAFETY: pops the layer pushed above.
        unsafe { dc.ctx.PopLayer() };
        drawn
    })?;
    Ok(((tx, ty, inside), spots))
}

/// Saves premultiplied BGRA pixels as a PNG (checks and pictures).
pub fn save_png(path: &std::path::Path, pixels: &[u8], width: u32, height: u32) -> WinResult<()> {
    use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory, WICBitmapEncoderNoCache};
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    // SAFETY: WIC encoding on this COM thread from a buffer of the stated size.
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromFilename(&windows::core::HSTRING::from(path.as_os_str()), windows::Win32::Foundation::GENERIC_WRITE.0)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or_else(windows::core::Error::empty)?;
        frame.Initialize(None)?;
        frame.SetSize(width, height)?;
        let mut format = GUID_WICPixelFormat32bppPBGRA;
        frame.SetPixelFormat(&mut format)?;
        frame.WritePixels(height, width * 4, pixels)?;
        frame.Commit()?;
        encoder.Commit()
    }
}

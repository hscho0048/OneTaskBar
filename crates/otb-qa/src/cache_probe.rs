//! `otb-qa cache-probe <kind>`: what one kind of drawing leaves on the device for good (plan §9.6: the ~65 MiB that
//! quick settings and search leave once). In a fresh process: an empty offscreen draw first (the context, the target and
//! the PNG path paid), then twenty draws of `kind`, then the device trimmed (`ClearResources` and DXGI `Trim`); the
//! process's private working set, commit and video memory after each step. `cache-probe all` runs every kind, each in
//! its own process.

use otb_core::{Color, Rect};
use otb_gfx::{ComApartment, GraphicsDevice};
use otb_theme::{CornerShape, DrawCtx, GeometryCache, PaintCache, ThemeStyle};
use windows::Win32::Graphics::Direct2D::ID2D1DeviceContext;

pub const KINDS: [&str; 23] = ["none", "solid", "stroke-solid", "stroke-gradient", "stroke-lens", "fill-stroke-lens", "fill-stroke-flush", "fill-fill-alpha", "gradient", "gradient-1", "geom-shared", "geom-moved", "geom-placed", "linear-rect", "linear-shared", "linear-2stops", "radial", "layer", "slider", "plate", "text-en", "text-ko", "text-mixed"];

fn memory(device: &GraphicsDevice) -> (f64, f64, f64) {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2};
    let mut counters = PROCESS_MEMORY_COUNTERS_EX2 { cb: size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32, ..Default::default() };
    // SAFETY: fills the local counters for this process.
    let _ = unsafe { GetProcessMemoryInfo(windows::Win32::System::Threading::GetCurrentProcess(), (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX2).cast::<PROCESS_MEMORY_COUNTERS>(), counters.cb) };
    let video = |group| -> u64 {
        use windows::core::Interface;
        // SAFETY: plain adapter queries on the live device.
        unsafe {
            let Ok(adapter) = device.dxgi().GetAdapter().and_then(|a| a.cast::<windows::Win32::Graphics::Dxgi::IDXGIAdapter3>()) else { return 0 };
            let mut info = windows::Win32::Graphics::Dxgi::DXGI_QUERY_VIDEO_MEMORY_INFO::default();
            adapter.QueryVideoMemoryInfo(0, group, &mut info).map_or(0, |()| info.CurrentUsage)
        }
    };
    let gpu = video(windows::Win32::Graphics::Dxgi::DXGI_MEMORY_SEGMENT_GROUP_LOCAL) + video(windows::Win32::Graphics::Dxgi::DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL);
    let mib = |b: u64| b as f64 / 1_048_576.0;
    (mib(counters.PrivateWorkingSetSize as u64), mib(counters.PrivateUsage as u64), mib(gpu))
}

fn draw(device: &GraphicsDevice, kind: &str, ctx: &ID2D1DeviceContext, caches: &mut (GeometryCache, PaintCache, otb_widgets::text::TextFormatCache)) {
    let (geom_cache, paint_cache, formats) = caches;
    let mut dc = DrawCtx { ctx, factory: device.d2d_factory(), geom_cache, paint_cache, generation: device.generation() };
    let look = ThemeStyle { version: 95, ..ThemeStyle::default() };
    let count = std::env::var("OTB_PROBE_COUNT").ok().and_then(|c| c.parse().ok()).unwrap_or(if kind.ends_with("-1") { 1 } else { 20 });
    let film = otb_theme::card_film_stops();
    let shared = otb_theme::build_linear_gradient_brush(ctx, &film, (0.0, 0.0), (120.0, 14.0)).ok();
    for i in 0..count {
        let y = 10.0 + i as f32 * 18.0;
        let row = Rect::from_ltrb(10.0, y, 390.0, y + 14.0);
        let _ = match kind {
            "solid" => otb_theme::fill_shape(&mut dc, row, CornerShape::g2(7.0), Color::new(0.5, 0.6, 0.7, 0.8)),
            "gradient" | "gradient-1" => otb_theme::draw_film(&mut dc, look, row, CornerShape::g2(7.0), 1.0),
            "linear-rect" | "linear-2stops" => {
                let stops: Vec<(f32, Color)> = if kind == "linear-2stops" { vec![film[0], film[film.len() - 1]] } else { film.to_vec() };
                otb_theme::build_linear_gradient_brush(dc.ctx, &stops, (row.left, row.top), (row.right, row.bottom)).map(|brush| {
                    // SAFETY: a fill on this context.
                    unsafe { dc.ctx.FillRectangle(&windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: row.left, top: row.top, right: row.right, bottom: row.bottom }, &brush) };
                })
            }
            // One brush, the G2 path filled twenty times (as draw_film, but the brush made once).
            "geom-shared" | "geom-placed" => {
                let built = if kind == "geom-placed" {
                    // The path built where it is drawn: no transform.
                    otb_theme::build_contour(row, CornerShape::g2(7.0)).to_d2d_geometry(dc.factory)
                } else {
                    otb_theme::build_contour(Rect::from_ltrb(0.0, 0.0, row.width(), row.height()), CornerShape::g2(7.0)).to_d2d_geometry(dc.factory)
                };
                let brush = if kind == "geom-placed" { otb_theme::build_linear_gradient_brush(dc.ctx, &film, (row.left, row.top), (row.right, row.bottom)).ok() } else { shared.clone() };
                if let (Ok(path), Some(brush)) = (built, brush) {
                    let _tx = (kind == "geom-shared").then(|| otb_theme::TransformGuard::translate(dc.ctx, row.left, row.top));
                    // SAFETY: a fill on this context with a brush made on it.
                    unsafe { dc.ctx.FillGeometry(&path, &brush, None) };
                }
                Ok(())
            }
            // One brush whose ends move for each row (a cached brush re-aimed per draw).
            "geom-moved" => {
                if let (Ok(path), Some(brush)) = (otb_theme::build_contour(row, CornerShape::g2(7.0)).to_d2d_geometry(dc.factory), &shared) {
                    // SAFETY: re-aims and fills with a brush made on this context.
                    unsafe {
                        brush.SetStartPoint(windows_numerics::Vector2 { X: row.left + i as f32, Y: row.top });
                        brush.SetEndPoint(windows_numerics::Vector2 { X: row.right - i as f32, Y: row.bottom });
                        dc.ctx.FillGeometry(&path, brush, None);
                    }
                }
                Ok(())
            }
            "linear-shared" => {
                if let Some(brush) = &shared {
                    // SAFETY: a fill on this context with a brush made on it.
                    unsafe { dc.ctx.FillRectangle(&windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: row.left, top: row.top, right: row.right, bottom: row.bottom }, brush) };
                }
                Ok(())
            }
            "radial" => {
                use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_GRADIENT_STOP};
                use windows::Win32::Graphics::Direct2D::{D2D1_BRUSH_PROPERTIES, D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES};
                let stops = [
                    D2D1_GRADIENT_STOP { position: 0.0, color: otb_theme::to_d2d_color(Color::new(1.0, 0.5, 0.2, 1.0)) },
                    D2D1_GRADIENT_STOP { position: 1.0, color: otb_theme::to_d2d_color(Color::new(1.0, 0.5, 0.2, 0.0)) },
                ];
                // SAFETY: a brush and a fill on this context.
                unsafe {
                    use windows::core::Interface;
                    dc.ctx.cast::<windows::Win32::Graphics::Direct2D::ID2D1RenderTarget>().and_then(|rt| rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)).and_then(|c| {
                        let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center: windows_numerics::Vector2 { X: 200.0, Y: y }, gradientOriginOffset: windows_numerics::Vector2 { X: 0.0, Y: 0.0 }, radiusX: 190.0, radiusY: 9.0 };
                        let brush = dc.ctx.CreateRadialGradientBrush(&props, Some(&D2D1_BRUSH_PROPERTIES { opacity: 1.0, transform: windows_numerics::Matrix3x2::identity() }), &c)?;
                        dc.ctx.FillRectangle(&D2D_RECT_F { left: row.left, top: row.top, right: row.right, bottom: row.bottom }, &brush);
                        Ok(())
                    })
                }
            }
            "layer" => {
                use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
                use windows::Win32::Graphics::Direct2D::{D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1};
                use windows::core::Interface;
                let shape = otb_theme::build_contour(row, CornerShape::Pill).to_d2d_geometry(dc.factory);
                shape.and_then(|shape| {
                    let params = D2D1_LAYER_PARAMETERS1 {
                        contentBounds: D2D_RECT_F { left: row.left, top: row.top, right: row.right, bottom: row.bottom },
                        geometricMask: std::mem::ManuallyDrop::new(Some(shape.cast()?)),
                        maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                        maskTransform: windows_numerics::Matrix3x2::identity(),
                        opacity: 1.0,
                        opacityBrush: std::mem::ManuallyDrop::new(None),
                        layerOptions: D2D1_LAYER_OPTIONS1_NONE,
                    };
                    // SAFETY: pushed and popped on the same context.
                    unsafe { dc.ctx.PushLayer(&params, None) };
                    drop(std::mem::ManuallyDrop::into_inner(params.geometricMask));
                    let out = otb_theme::fill_shape(&mut dc, row, CornerShape::g2(2.0), Color::new(1.0, 1.0, 1.0, 1.0));
                    // SAFETY: pops the layer pushed above.
                    unsafe { dc.ctx.PopLayer() };
                    out
                })
            }
            "slider" => otb_widgets::pill_slider::draw_glass_slider(&mut dc, look, row, 40 + i, true, false),
            "stroke-solid" => otb_theme::stroke_shape(&mut dc, row, CornerShape::g2(7.0), Color::new(1.0, 1.0, 1.0, 0.5), 0.85),
            "stroke-gradient" => otb_theme::linear_gradient(&mut dc, &film, (0.0, 0.0), (row.width(), row.height()), 1.0).and_then(|brush| {
                use windows::core::Interface;
                otb_theme::stroke_g2_with_brush(&mut dc, row, CornerShape::g2(7.0), 0.85, &brush.cast()?)
            }),
            // A solid fill, then another solid one of a different alpha (no brush-kind change).
            "fill-fill-alpha" => otb_theme::fill_shape(&mut dc, row, CornerShape::g2(7.0), Color::new(0.07, 0.09, 0.12, 0.3))
                .and_then(|()| otb_theme::stroke_shape(&mut dc, row, CornerShape::g2(7.0), Color::new(1.0, 1.0, 1.0, 0.5), 0.85)),
            "stroke-lens" | "fill-stroke-lens" | "fill-stroke-flush" => {
                if kind == "fill-stroke-flush" {
                    // SAFETY: submits the batch so far on this context.
                    let _ = unsafe { dc.ctx.Flush(None, None) };
                }
                let (w, h) = (row.width(), row.height());
                let filled = if kind != "stroke-lens" { otb_theme::fill_shape(&mut dc, row, CornerShape::g2(7.0), Color::new(0.07, 0.09, 0.12, 0.3)) } else { Ok(()) };
                filled.and_then(|()| otb_theme::linear_gradient(&mut dc, &otb_theme::lens_rim_stops(), (w * 0.16, 0.0), (w * 0.746, h), 1.0)).and_then(|brush| {
                    use windows::core::Interface;
                    otb_theme::stroke_g2_with_brush(&mut dc, row, CornerShape::g2(7.0), 0.85, &brush.cast()?)
                })
            }
            "plate" => otb_theme::draw_glass_plate(&mut dc, look, row, CornerShape::g2(7.0), true),
            text if text.starts_with("text") => {
                let words = match text {
                    "text-en" => format!("Quick settings {i} brightness volume"),
                    "text-ko" => format!("빠른 설정 {i} 밝기와 음량 알림 지우기"),
                    _ => format!("Now playing {i} · 지금 재생 중 ♪ — «Track»"),
                };
                formats
                    .format(device.write_factory(), otb_widgets::text::FontKind::Ui, 12.0 + (i % 4) as f32, 400 + (i % 3) as u32 * 100, otb_widgets::text::TextAlign::Leading, false)
                    .and_then(|format| otb_widgets::text::draw_text(dc.ctx, dc.paint_cache, dc.generation, &words, &format, row, Color::new(1.0, 1.0, 1.0, 1.0)))
            }
            _ => Ok(()),
        };
    }
}

pub fn run(args: &[String]) -> i32 {
    let kind = args.first().map_or("none", String::as_str);
    if kind == "all" {
        let Ok(exe) = std::env::current_exe() else { return 1 };
        let failed = KINDS.iter().filter(|k| !std::process::Command::new(&exe).args(["cache-probe", k]).status().is_ok_and(|s| s.success())).count();
        return i32::from(failed > 0);
    }
    let folder = std::env::temp_dir().join("otb-cache-probe");
    let Ok(_com) = ComApartment::sta() else { return 1 };
    let Ok(device) = GraphicsDevice::new() else { return 1 };
    if let Some(limit) = std::env::var("OTB_PROBE_TEXTURE_MB").ok().and_then(|m| m.parse::<u64>().ok()) {
        // SAFETY: a cache limit on the live device.
        unsafe { device.d2d_device().SetMaximumTextureMemory(limit * 1_048_576) };
    }
    let mut caches = (GeometryCache::new(64), PaintCache::new(16, 8), otb_widgets::text::TextFormatCache::new(device.write_factory()));
    let settle = || std::thread::sleep(std::time::Duration::from_millis(800));
    let _ = otb_gfx::render_offscreen_to_png(&device, 400, 380, 2.0, &folder.join("empty.png"), |_| {});
    device.trim();
    settle();
    let before = memory(&device);
    let _ = otb_gfx::render_offscreen_to_png(&device, 400, 380, 2.0, &folder.join(format!("{kind}.png")), |ctx| draw(&device, kind, ctx, &mut caches));
    settle();
    let drawn = memory(&device);
    // The caches this process keeps go too, as a released panel's do.
    caches = (GeometryCache::new(64), PaintCache::new(16, 8), otb_widgets::text::TextFormatCache::new(device.write_factory()));
    drop(caches);
    device.trim();
    settle();
    let trimmed = memory(&device);
    let d = |a: (f64, f64, f64), b: (f64, f64, f64)| format!("WS {:+.1} commit {:+.1} GPU {:+.1}", b.0 - a.0, b.1 - a.1, b.2 - a.2);
    println!("{kind:<11} drawn: {} | after trim: {}", d(before, drawn), d(before, trimmed));
    0
}

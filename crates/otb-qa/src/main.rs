//! Dedicated integration tests, probes, and visual QA runner (excluded from production).

mod cache_probe;
mod captures;
mod dock_preview;
mod flight_check;
mod guard_verify;
mod widget_host;
mod widget_pictures;
mod taskbar_mask_check;

use std::path::{Path, PathBuf};

use otb_core::{Color, Point, Rect};
use otb_gfx::{ComApartment, GraphicsDevice, render_offscreen_to_png};
use otb_theme::{
    CornerShape, DrawCtx, GeometryCache, GrooveEdge, IconSquircleCache, MembraneSheet, PaintCache,
    RadiusToken, ThemeStyle, build_membrane_contour, concentric, draw_card, draw_glass_plate,
    fill_shape, stroke_shape, to_d2d_color,
};
use otb_widgets::{
    BatteryCharge, GlassMenuItem, GlassMenuLayout, PillOptions, TextAlign, TextFormatCache,
    draw_battery_pill, draw_classic_slider, draw_glass_menu, draw_glass_slider, draw_text,
};
use windows::Win32::Graphics::Direct2D::ID2D1DeviceContext;
use windows::core::Result as WinResult;

const SHEET_WIDTH: u32 = 900;
const SHEET_HEIGHT: u32 = 640;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("captures") => std::process::exit(captures::run(&args[2..])),
        Some("cache-probe") => std::process::exit(cache_probe::run(&args[2..])),
        Some("dock-preview") => std::process::exit(dock_preview::run(&args[2..])),
        Some("taskbar-mask-check") => std::process::exit(taskbar_mask_check::run(&args[2..])),
        Some("guard-verify") => std::process::exit(guard_verify::run(&args[2..])),
        Some("flight-check") => std::process::exit(flight_check::run(&args[2..])),
        Some("widget-host") => std::process::exit(widget_host::run(&args[2..])),
        Some("widget-pictures") => std::process::exit(widget_pictures::run(&args[2..])),
        Some("phase1-samples") => {
            let mut out_dir = PathBuf::from(".qa-data/phase1");
            let mut idx = 2;
            while idx < args.len() {
                if args[idx] == "--out"
                    && let Some(val) = args.get(idx + 1)
                {
                    out_dir = PathBuf::from(val);
                    idx += 2;
                    continue;
                }
                idx += 1;
            }
            if let Err(err) = run_phase1_samples(&out_dir) {
                eprintln!("phase1-samples failed: {err}");
                std::process::exit(1);
            }
        }
        _ => {
            println!("Usage: otb-qa phase1-samples [--out <dir>]");
        }
    }
}

fn run_phase1_samples(out_dir: &Path) -> WinResult<()> {
    std::fs::create_dir_all(out_dir).ok();
    let _com = ComApartment::sta()?;
    let device = GraphicsDevice::new()?;
    let samples = [
        (1.0f32, out_dir.join("g2-vs-circle-1x.png")),
        (2.0f32, out_dir.join("g2-vs-circle-2x.png")),
    ];

    for (scale, path) in samples {
        render_offscreen_to_png(&device, SHEET_WIDTH, SHEET_HEIGHT, scale, &path, |ctx| {
            if let Err(err) = draw_phase1_comparison_sheet(&device, ctx, scale) {
                eprintln!("draw error at {scale}x: {err}");
            }
        })?;
        println!("Saved {}", path.display());
    }
    Ok(())
}

fn draw_phase1_comparison_sheet(
    device: &GraphicsDevice,
    ctx: &ID2D1DeviceContext,
    scale: f32,
) -> WinResult<()> {
    let factory = device.d2d_factory();
    let write = device.write_factory();
    let mut geom_cache = GeometryCache::default();
    let mut paint_cache = PaintCache::default();
    let mut formats = TextFormatCache::new(write);
    let mut icon_cache = IconSquircleCache::new();
    let style = ThemeStyle::default();

    // Dark neutral slate canvas.
    // SAFETY: valid active D2D device context.
    unsafe { ctx.Clear(Some(&to_d2d_color(Color::from_rgb(0x10141C, 1.0)))) };

    let mut dc = DrawCtx {
        ctx,
        factory,
        geom_cache: &mut geom_cache,
        paint_cache: &mut paint_cache,
        generation: device.generation(),
    };

    let title_fmt = formats.ui(write, 18.0, 600, TextAlign::Leading)?;
    let label_fmt = formats.ui(write, 13.0, 600, TextAlign::Leading)?;
    let sub_fmt = formats.ui(write, 11.5, 400, TextAlign::Leading)?;
    let ink = Color::from_rgb(0xF5F7FC, 1.0);
    let muted = Color::from_rgb(0xB8C2D4, 1.0);
    let g2_accent = Color::from_rgb(0x4EE2FF, 1.0);
    let arc_accent = Color::from_rgb(0xFF6B8A, 1.0);

    draw_text(
        dc.ctx,
        dc.paint_cache,
        dc.generation,
        &format!(
            "OneTaskBar Phase 1.5: G2 vs Circle, Pill Clip (0/5/100%), Desktop Pill ({scale:.0}x)"
        ),
        &title_fmt,
        Rect::from_xywh(28.0, 20.0, 840.0, 28.0),
        ink,
    )?;

    // --- Row 1: G2 Card vs Circular-Arc Card vs Corner Overlay & IconSquircle ---
    let card_g2 = Rect::from_xywh(28.0, 62.0, 260.0, 130.0);
    let g2_outer = RadiusToken::Dialog.shape();
    draw_glass_plate(&mut dc, style, card_g2, g2_outer, true)?;
    stroke_shape(&mut dc, card_g2, g2_outer, g2_accent.with_alpha(0.75), 1.5)?;
    let nested_g2 = card_g2.inset(12.0, 12.0);
    let g2_inner = concentric(g2_outer, 12.0);
    draw_card(&mut dc, style, nested_g2, g2_inner, 1.0)?;
    stroke_shape(&mut dc, nested_g2, g2_inner, ink.with_alpha(0.35), 1.0)?;
    draw_text(
        dc.ctx,
        dc.paint_cache,
        dc.generation,
        "1. ContinuousG2 (r=28, concentric 16)",
        &label_fmt,
        Rect::from_xywh(28.0, 198.0, 260.0, 22.0),
        g2_accent,
    )?;

    let card_arc = Rect::from_xywh(316.0, 62.0, 260.0, 130.0);
    let arc_outer = CornerShape::ContinuousG2 {
        radius: 28.0,
        smoothing: 0.0,
    };
    draw_glass_plate(&mut dc, style, card_arc, arc_outer, true)?;
    stroke_shape(&mut dc, card_arc, arc_outer, arc_accent.with_alpha(0.75), 1.5)?;
    let nested_arc = card_arc.inset(12.0, 12.0);
    let arc_inner = concentric(arc_outer, 12.0);
    draw_card(&mut dc, style, nested_arc, arc_inner, 1.0)?;
    stroke_shape(&mut dc, nested_arc, arc_inner, ink.with_alpha(0.35), 1.0)?;
    draw_text(
        dc.ctx,
        dc.paint_cache,
        dc.generation,
        "2. Circular Arc (G1 r=28, s=0.0)",
        &label_fmt,
        Rect::from_xywh(316.0, 198.0, 260.0, 22.0),
        arc_accent,
    )?;

    // Box 3: Overlay Diff (r=24 full smoothing s=0.6 vs G1 circular arc) + IconSquircle (n=2.8)
    let overlay_box = Rect::from_xywh(604.0, 62.0, 132.0, 130.0);
    fill_shape(
        &mut dc,
        overlay_box,
        CornerShape::g2(12.0),
        Color::from_rgb(0x181E2A, 1.0),
    )?;
    let sample_box = overlay_box.inset(12.0, 12.0);
    stroke_shape(&mut dc, sample_box, CornerShape::g2(24.0), g2_accent, 3.0)?;
    stroke_shape(
        &mut dc,
        sample_box,
        CornerShape::ContinuousG2 {
            radius: 24.0,
            smoothing: 0.0,
        },
        arc_accent,
        1.25,
    )?;
    draw_text(
        dc.ctx,
        dc.paint_cache,
        dc.generation,
        "G2 (Cyan) vs Arc (Coral)",
        &sub_fmt,
        Rect::from_xywh(604.0, 200.0, 145.0, 22.0),
        muted,
    )?;

    let icon_box = Rect::from_xywh(756.0, 76.0, 108.0, 108.0);
    let icon_brush = dc
        .paint_cache
        .brush(dc.ctx, dc.generation, Color::from_rgb(0x3D9BFF, 0.92))?;
    icon_cache.fill_squircle(dc.ctx, dc.factory, icon_box, &icon_brush.clone().into())?;
    stroke_shape(
        &mut dc,
        icon_box,
        CornerShape::IconSquircle,
        Color::WHITE.with_alpha(0.6),
        1.2,
    )?;
    draw_text(
        dc.ctx,
        dc.paint_cache,
        dc.generation,
        "IconSquircle (n=2.8)",
        &sub_fmt,
        Rect::from_xywh(752.0, 200.0, 128.0, 22.0),
        muted,
    )?;

    // --- Row 2: Circle Preservation, Pill Sliders, BatteryPills ---
    draw_text(
        dc.ctx,
        dc.paint_cache,
        dc.generation,
        "3. Circle Preservation (50% stays Circle) & Pill Sliders / BatteryPills",
        &label_fmt,
        Rect::from_xywh(28.0, 240.0, 560.0, 24.0),
        ink,
    )?;

    // Explicit Circle vs G2(r=w/2) on 64x64 square vs G2(r=16) Tile
    let circ_a = Rect::from_xywh(32.0, 276.0, 68.0, 68.0);
    fill_shape(&mut dc, circ_a, CornerShape::Circle, Color::from_rgb(0x3DD68C, 0.25))?;
    stroke_shape(&mut dc, circ_a, CornerShape::Circle, g2_accent, 2.0)?;
    draw_text(
        dc.ctx,
        dc.paint_cache,
        dc.generation,
        "Circle",
        &sub_fmt,
        Rect::from_xywh(32.0, 350.0, 68.0, 18.0),
        muted,
    )?;

    let circ_b = Rect::from_xywh(118.0, 276.0, 68.0, 68.0);
    fill_shape(&mut dc, circ_b, CornerShape::g2(34.0), Color::from_rgb(0x9A6BFF, 0.25))?;
    stroke_shape(&mut dc, circ_b, CornerShape::g2(34.0), Color::from_rgb(0x9A6BFF, 1.0), 2.0)?;
    draw_text(
        dc.ctx,
        dc.paint_cache,
        dc.generation,
        "G2(w/2)->Circle",
        &sub_fmt,
        Rect::from_xywh(108.0, 350.0, 96.0, 18.0),
        muted,
    )?;

    let sq_tile = Rect::from_xywh(214.0, 276.0, 68.0, 68.0);
    fill_shape(&mut dc, sq_tile, RadiusToken::Tile.shape(), Color::from_rgb(0xFF8A3D, 0.25))?;
    stroke_shape(&mut dc, sq_tile, RadiusToken::Tile.shape(), Color::from_rgb(0xFF8A3D, 1.0), 2.0)?;
    draw_text(
        dc.ctx,
        dc.paint_cache,
        dc.generation,
        "G2 Tile (r=16)",
        &sub_fmt,
        Rect::from_xywh(208.0, 350.0, 88.0, 18.0),
        muted,
    )?;

    // Glass Pill Sliders at 0%, 5%, 100% (outer Pill clip + matching 0.65 rim) + Classic 8% / 74%
    draw_glass_slider(&mut dc, style, Rect::from_xywh(316.0, 266.0, 120.0, 24.0), 0, true, false)?;
    draw_glass_slider(&mut dc, style, Rect::from_xywh(446.0, 266.0, 120.0, 24.0), 5, true, false)?;
    draw_glass_slider(&mut dc, style, Rect::from_xywh(316.0, 296.0, 250.0, 24.0), 100, true, false)?;
    draw_classic_slider(&mut dc, Rect::from_xywh(316.0, 326.0, 118.0, 22.0), 8)?;
    draw_classic_slider(&mut dc, Rect::from_xywh(448.0, 326.0, 118.0, 22.0), 74)?;
    draw_text(
        dc.ctx,
        dc.paint_cache,
        dc.generation,
        "Glass PillSlider: 0% / 5% / 100% & Classic 8% / 74%",
        &sub_fmt,
        Rect::from_xywh(316.0, 352.0, 268.0, 18.0),
        muted,
    )?;

    // BatteryPills (84% charge + 16% low red + 72% rest + Desktop 65W on_dark dark-ink-on-white)
    let charge = BatteryCharge {
        morph: 0.0,
        phase: 0.28,
        reveal: 1.0,
        expanded_width: 164.0,
        expanded_height: 32.0,
    };
    draw_battery_pill(
        &mut dc,
        write,
        &mut formats,
        Rect::from_xywh(604.0, 268.0, 74.0, 28.0),
        Some(84),
        true,
        true,
        Some(charge),
        None,
    )?;
    draw_battery_pill(
        &mut dc,
        write,
        &mut formats,
        Rect::from_xywh(694.0, 268.0, 74.0, 28.0),
        Some(16),
        false,
        true,
        None,
        None,
    )?;
    draw_battery_pill(
        &mut dc,
        write,
        &mut formats,
        Rect::from_xywh(784.0, 268.0, 74.0, 28.0),
        Some(72),
        false,
        false,
        None,
        Some(PillOptions::default()),
    )?;
    let desktop_opts = PillOptions {
        desktop_watts: 65,
        desktop_charge_icon: false,
        ..Default::default()
    };
    draw_battery_pill(
        &mut dc,
        write,
        &mut formats,
        Rect::from_xywh(604.0, 304.0, 88.0, 28.0),
        None,
        false,
        true,
        None,
        Some(desktop_opts),
    )?;
    draw_text(
        dc.ctx,
        dc.paint_cache,
        dc.generation,
        "BatteryPill: Charge / Low / Rest / 65W (on_dark)",
        &sub_fmt,
        Rect::from_xywh(604.0, 340.0, 276.0, 22.0),
        muted,
    )?;

    // --- Row 3: FluidLook G2 Membrane & GlassMenu Preview ---
    draw_text(
        dc.ctx,
        dc.paint_cache,
        dc.generation,
        "4. FluidLook G2 Membrane (groove + G2 shoulders) & GlassMenu (concentric 24/17)",
        &label_fmt,
        Rect::from_xywh(28.0, 386.0, 620.0, 24.0),
        ink,
    )?;

    let membrane_sheet = MembraneSheet {
        bounds: Rect::from_xywh(28.0, 422.0, 548.0, 178.0),
        shape: CornerShape::g2(24.0),
        edge: GrooveEdge::Top,
        depth: 16.0,
        at: 302.0,
        wide: 92.0,
    };
    let membrane_geom = build_membrane_contour(&membrane_sheet).to_d2d_geometry(dc.factory)?;
    let membrane_fill = dc
        .paint_cache
        .brush(dc.ctx, dc.generation, Color::from_rgb(0x222938, 0.92))?;
    let membrane_edge = dc.paint_cache.brush(dc.ctx, dc.generation, g2_accent)?;
    // SAFETY: valid D2D geometry and cached brushes on active device context.
    unsafe {
        dc.ctx.FillGeometry(&membrane_geom, &membrane_fill, None);
        dc.ctx.DrawGeometry(&membrane_geom, &membrane_edge, 1.5, None);
    }

    let menu_items = vec![
        GlassMenuItem { glyph: Some("home"), ..GlassMenuItem::action(1, "Pin to OneTaskBar") },
        GlassMenuItem { glyph: Some("power"), ..GlassMenuItem::action(2, "Quick Settings") },
        GlassMenuItem::separator(),
        GlassMenuItem::action(3, "Close panel"),
    ];
    let menu_fmt = formats.message(write, 13.0, 400, TextAlign::Leading, false)?;
    let menu_layout = GlassMenuLayout::measure(&menu_items, style, |txt| {
        otb_widgets::measure_text_width(write, &menu_fmt, txt)
    });
    draw_glass_menu(
        &mut dc,
        write,
        &mut formats,
        style,
        Point::new(604.0, 420.0),
        &menu_items,
        &menu_layout,
        Some(1),
        None,
        &mut otb_theme::GlyphPathCache::default(),
    )?;

    Ok(())
}

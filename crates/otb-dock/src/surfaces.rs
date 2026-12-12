//! The dock's three glass pieces (start, apps, status) as composition surfaces: placement from a [`DockLayout`],
//! glass outline and plate drawing (`native/src/dock/Dock.cpp:279-386`, `Dock::DrawStart/DrawApps/DrawStatus` plates).
//! The start glyph and apps row are painted on them by [`crate::paint`], the status pill by [`crate::status`].

use otb_core::{Color, Rect};
use otb_gfx::{GraphicsDevice, Surface, WinComp};
use otb_theme::{
    CornerShape, DrawCtx, GeometryCache, PaintCache, ThemeStyle, build_contour, draw_dock_plate, to_d2d_color,
};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::ID2D1Geometry;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::core::{Interface, Result as WinResult};

use crate::layout::{DockLayout, Edge, HEIGHT, START_SIZE};
use crate::paint::{DockIcons, DockScene, draw_apps, draw_start};
use crate::status::draw_status;

/// Where the dock sits on its monitor (pixels) and the user's vertical spacing (DIPs).
#[derive(Debug, Clone, Copy)]
pub struct DockMetrics {
    pub monitor: RECT,
    pub work: RECT,
    /// Replace mode reserves the band itself and floats from the monitor edge; preview mode floats above the taskbar.
    pub replace: bool,
    pub edge: Edge,
    pub spacing: f32,
    /// The dock hides itself: it floats over the windows at its gap, never pushed out of the work area (it keeps no
    /// band then, `band::own_band`).
    pub auto_hide: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece {
    Start,
    Apps,
    Status,
}

pub struct DockSurfaces {
    start: Surface,
    apps: Surface,
    status: Surface,
    geom_cache: GeometryCache,
    paint_cache: PaintCache,
    style: ThemeStyle,
    icons: DockIcons,
    /// Each piece's size in DIPs as last placed, for repaints that do not move it.
    bounds: [Rect; 3],
    /// The dragged app's icon under the pointer (click-through), made on the first drag.
    ghost: Option<Surface>,
    /// Place and paint without showing (the dock is slid away): nothing flashes on screen.
    keep_hidden: bool,
    /// The Dex bar: the apps piece alone, square, its own tint instead of the plate.
    dex: bool,
}

fn index(piece: Piece) -> usize {
    match piece {
        Piece::Start => 0,
        Piece::Apps => 1,
        Piece::Status => 2,
    }
}

impl DockSurfaces {
    pub fn new(comp: &WinComp, style: ThemeStyle) -> WinResult<Self> {
        let make = |title: &str| -> WinResult<Surface> {
            let mut s = Surface::new(comp, title, false, true)?;
            s.set_dock_glass(true);
            Ok(s)
        };
        let dock = Self {
            start: make("One TaskBar \u{b7} start")?,
            apps: make("One TaskBar \u{b7} apps")?,
            status: make("One TaskBar \u{b7} status")?,
            geom_cache: GeometryCache::new(16),
            paint_cache: PaintCache::new(16, 8),
            style,
            icons: DockIcons::default(),
            bounds: [Rect::from_xywh(0.0, 0.0, 0.0, 0.0); 3],
            ghost: None,
            keep_hidden: false,
            dex: false,
        };
        dock.icons.set_wake(dock.apps.hwnd());
        Ok(dock)
    }

    pub fn surface(&self, piece: Piece) -> &Surface {
        match piece {
            Piece::Start => &self.start,
            Piece::Apps => &self.apps,
            Piece::Status => &self.status,
        }
    }

    /// Pixel box of each piece for `layout` on `metrics` at `scale` (`px(dip)` = monitor left + round(dip*scale)).
    pub fn boxes(layout: &DockLayout, metrics: &DockMetrics, scale: f32) -> [(Piece, RECT); 3] {
        let rect = |left: i32, top: i32, w: i32, h: i32| RECT { left, top, right: left + w, bottom: top + h };
        let size = |dip: f32| (dip * scale + 0.5) as i32;
        if layout.dex_left.is_some() {
            // `Dock::LayoutDex`: the whole monitor width on its bottom edge; start and status stay hidden (they share
            // the bar's box so the in-use area is the bar).
            let height = size(crate::layout::DEX_BAR);
            let mut top = metrics.monitor.bottom - height;
            if metrics.replace && !metrics.auto_hide {
                top = clear_of(top, height, metrics.work.bottom, metrics.monitor.bottom, true);
            }
            let bar = rect(metrics.monitor.left, top, metrics.monitor.right - metrics.monitor.left, height);
            return [(Piece::Start, bar), (Piece::Apps, bar), (Piece::Status, bar)];
        }
        if metrics.edge.vertical() {
            // `Dock::LayoutSide`: 12 from the side (inside the work area unless replacing), pieces down the height.
            let cross = size(HEIGHT);
            let gap = (12.0 * scale) as i32;
            let x = if metrics.edge == Edge::Left {
                let x = metrics.monitor.left + gap;
                if metrics.auto_hide && metrics.replace { x } else if metrics.replace { clear_of(x, cross, metrics.work.left, metrics.monitor.left, false) } else { x.max(metrics.work.left + gap) }
            } else {
                let x = metrics.monitor.right - gap - cross;
                if metrics.auto_hide && metrics.replace { x } else if metrics.replace { clear_of(x, cross, metrics.work.right, metrics.monitor.right, true) } else { x.min(metrics.work.right - gap - cross) }
            };
            // Along the height from the work area's top unless replacing: a shown taskbar stays clear (C++ uses the
            // monitor; plan §9.1).
            let base = if metrics.replace { metrics.monitor.top } else { metrics.work.top };
            let py = |dip: f32| base + size(dip);
            return [
                (Piece::Start, rect(x + size(2.0), py(layout.start_x), size(START_SIZE), size(START_SIZE))),
                (Piece::Apps, rect(x, py(layout.apps_x), cross, size(layout.apps_width))),
                (Piece::Status, rect(x, py(layout.status_x), cross, size(layout.status_width))),
            ];
        }
        let px = |dip: f32| metrics.monitor.left + (dip * scale + 0.5) as i32;
        let height = (HEIGHT * scale + 0.5) as i32;
        let gap = (metrics.spacing * scale) as i32;
        let top = match (metrics.edge == Edge::Top, metrics.replace) {
            (true, true) if metrics.auto_hide => metrics.monitor.top + gap,
            (false, true) if metrics.auto_hide => metrics.monitor.bottom - gap - height,
            (true, true) => clear_of(metrics.monitor.top + gap, height, metrics.work.top, metrics.monitor.top, false),
            (true, false) => metrics.work.top + gap,
            (false, true) => clear_of(metrics.monitor.bottom - gap - height, height, metrics.work.bottom, metrics.monitor.bottom, true),
            (false, false) => metrics.work.bottom - gap - height,
        };
        let start_size = (START_SIZE * scale + 0.5) as i32;
        let start_top = top + (2.0 * scale + 0.5) as i32;
        [
            (Piece::Start, rect(px(layout.start_x), start_top, start_size, start_size)),
            (Piece::Apps, rect(px(layout.apps_x), top, (layout.apps_width * scale + 0.5) as i32, height)),
            (Piece::Status, rect(px(layout.status_x), top, (layout.status_width * scale + 0.5) as i32, height)),
        ]
    }

    /// The band a replacing dock needs on its edge, gap included on both sides (`Dock::Reserve`), in pixels at `scale`.
    pub fn needed_band(layout: &DockLayout, metrics: &DockMetrics, scale: f32) -> i32 {
        let size = |dip: f32| (dip * scale + 0.5) as i32;
        if layout.dex_left.is_some() {
            return size(crate::layout::DEX_BAR);
        }
        let gap = if metrics.edge.vertical() { 12.0 } else { metrics.spacing };
        size(HEIGHT) + 2 * (gap * scale) as i32
    }

    /// Places, shapes, draws and shows the three pieces; returns their window rectangles in pixels.
    pub fn show(
        &mut self,
        comp: &mut WinComp,
        device: &GraphicsDevice,
        monitor: HMONITOR,
        metrics: &DockMetrics,
        layout: &DockLayout,
        scene: &DockScene<'_>,
    ) -> WinResult<[(Piece, RECT); 3]> {
        for piece in [&mut self.start, &mut self.apps, &mut self.status] {
            piece.use_monitor_dpi(monitor);
        }
        let scale = self.apps.scale();
        let boxes = Self::boxes(layout, metrics, scale);
        self.dex = layout.dex_left.is_some();
        if self.dex {
            self.start.hide();
            self.status.hide();
        }
        for (piece, rect) in boxes {
            if self.dex && piece != Piece::Apps {
                continue;
            }
            let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
            let (w_dip, h_dip) = (w as f32 / scale, h as f32 / scale);
            let shape = self.shape(piece);
            let surface = self.surface_mut(piece);
            surface.place(comp, rect.left, rect.top, w, h)?;
            let bounds = Rect::from_xywh(0.0, 0.0, w_dip, h_dip);
            let contour = build_contour(bounds, shape);
            if let Ok(path) = contour.to_d2d_geometry(device.d2d_factory())
                && let Ok(geometry) = path.cast::<ID2D1Geometry>()
            {
                let _ = surface.set_glass_outline(comp, device, &geometry);
            }
            surface.set_input_area(bounds);
            self.bounds[index(piece)] = bounds;
            self.repaint(comp, device, piece, layout, scene)?;
            let keep_hidden = self.keep_hidden;
            let surface = self.surface_mut(piece);
            surface.set_plate_opacity(1.0);
            surface.set_backdrop_opacity(1.0);
            if !keep_hidden {
                surface.show(comp)?;
            }
        }
        Ok(boxes)
    }

    fn shape(&self, piece: Piece) -> CornerShape {
        match piece {
            Piece::Start => CornerShape::Circle,
            _ if self.dex => CornerShape::g2(0.0),
            _ => CornerShape::Pill,
        }
    }

    /// A new material style (colour mode, outline); the caller repaints. True when it changed.
    pub fn set_style(&mut self, style: ThemeStyle) -> bool {
        let changed = self.style != style;
        self.style = style;
        changed
    }

    /// While set, [`DockSurfaces::show`] places and paints the pieces but leaves them hidden.
    pub fn set_keep_hidden(&mut self, hidden: bool) {
        self.keep_hidden = hidden;
    }

    fn surface_mut(&mut self, piece: Piece) -> &mut Surface {
        match piece {
            Piece::Start => &mut self.start,
            Piece::Apps => &mut self.apps,
            Piece::Status => &mut self.status,
        }
    }

    /// Redraws one piece where it is (motion frames, new values, arrived icons).
    pub fn repaint(&mut self, comp: &WinComp, device: &GraphicsDevice, piece: Piece, layout: &DockLayout, scene: &DockScene<'_>) -> WinResult<()> {
        self.repaint_part(comp, device, piece, layout, scene, false)
    }

    /// `repaint`, or with `clock_only` just the status piece's clock strip (the rest of the piece kept): a ticking
    /// clock no longer draws the plate, the tray and the pills again every second.
    pub fn repaint_part(&mut self, comp: &WinComp, device: &GraphicsDevice, piece: Piece, layout: &DockLayout, scene: &DockScene<'_>, clock_only: bool) -> WinResult<()> {
        let bounds = self.bounds[index(piece)];
        let shape = self.shape(piece);
        let dex = self.dex;
        let style = self.style;
        let scale = self.apps.scale();
        let (factory, generation, write) = (device.d2d_factory(), device.generation(), device.write_factory());
        let Self { start, apps, status, geom_cache, paint_cache, icons, .. } = self;
        let surface = match piece {
            Piece::Start => start,
            Piece::Apps => apps,
            Piece::Status => status,
        };
        let paint = |ctx: &windows::Win32::Graphics::Direct2D::ID2D1DeviceContext| {
            // SAFETY: valid device context scaled to DIPs by `Surface::draw`.
            unsafe { ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0)))) };
            let mut dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
            if !dex {
                let _ = draw_dock_plate(&mut dc, style, bounds, shape);
            }
            // ponytail: a failed glyph/icon draw leaves the bare plate; nothing to recover per frame.
            let _ = match piece {
                Piece::Start => draw_start(&mut dc, scene),
                Piece::Apps => draw_apps(&mut dc, write, layout, scene, icons, scale),
                Piece::Status => draw_status(&mut dc, write, layout, scene.status, scene.dark_ink[2], icons, scene.motion).and_then(|()| {
                    let Some(tray) = scene.tray else { return Ok(()) };
                    let formats = icons.formats.get_or_insert_with(|| otb_widgets::text::TextFormatCache::new(write));
                    tray.draw(&mut dc, write, formats, crate::paint::ink(scene.dark_ink[2], 1.0))
                }),
            };
        };
        if clock_only && piece == Piece::Status {
            // The strip along the row the clock takes, across the whole piece (a vertical dock runs down).
            let (from, to) = (layout.clock_x - 2.0, layout.clock_x + layout.clock_width + 2.0);
            let part = if layout.vertical { (0.0, from, bounds.width(), to) } else { (from, 0.0, to, bounds.height()) };
            return surface.draw_part(comp, part, paint);
        }
        surface.draw(comp, paint)
    }

    /// Shows the dragged app's icon centred on `at` (screen pixels), 42 DIPs with the icon at 30 (`DragStart`).
    pub fn show_ghost(&mut self, comp: &WinComp, device: &GraphicsDevice, item: &crate::state::DockItem, at: windows::Win32::Foundation::POINT) -> WinResult<()> {
        if self.ghost.is_none() {
            self.ghost = Some(Surface::new(comp, "One TaskBar \u{b7} drag", true, false)?);
        }
        let scale = self.apps.scale();
        let size = (42.0 * scale + 0.5) as i32;
        let (factory, generation) = (device.d2d_factory(), device.generation());
        let Self { ghost, geom_cache, paint_cache, icons, .. } = self;
        let Some(ghost) = ghost.as_mut() else { return Ok(()) };
        ghost.place(comp, at.x - size / 2, at.y - size / 2, size, size)?;
        let pixels = (30.0 * 1.08 * scale + 0.5) as u32;
        ghost.draw(comp, |ctx| {
            // SAFETY: valid device context scaled to DIPs by `Surface::draw`.
            unsafe { ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0)))) };
            let dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
            if let Some(bitmap) = icons.bitmap(&dc, item, pixels) {
                let place = windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F { left: 6.0, top: 6.0, right: 36.0, bottom: 36.0 };
                // SAFETY: draw on the live context.
                unsafe { ctx.DrawBitmap(&bitmap, Some(&place), 0.94, windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None) };
            }
        })?;
        ghost.show(comp)
    }

    /// Places the hidden apps panel for `count` apps beside `anchor` (`DockOverflowPanel::Place`): grid, glass
    /// outline, plate.
    pub fn place_overflow(&mut self, comp: &mut WinComp, device: &GraphicsDevice, panel: &mut crate::overflow::OverflowPanel, count: usize, anchor: RECT, edge: Edge) -> WinResult<()> {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect};
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: monitor lookup with an initialised info block.
        let monitor = unsafe {
            let monitor = MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST);
            let _ = GetMonitorInfoW(monitor, &mut info);
            monitor
        };
        let surface = &mut panel.surface;
        surface.use_monitor_dpi(monitor);
        let scale = surface.scale();
        let screen = info.rcMonitor;
        let grid = crate::overflow::OverflowGrid::compute(count, (screen.right - screen.left) as f32 / scale, (screen.bottom - screen.top) as f32 / scale);
        panel.grid = grid;
        panel.scroll = panel.scroll.min(grid.scroll_most);
        let (w, h) = ((grid.width * scale).round() as i32, (grid.height * scale).round() as i32);
        let placed = crate::overflow::beside(&anchor, w, h, &screen, edge, (12.0 * scale).round() as i32);
        surface.place(comp, placed.left, placed.top, w, h)?;
        let bounds = Rect::from_xywh(0.0, 0.0, grid.width, grid.height);
        let shape = CornerShape::g2(crate::overflow::RADIUS);
        if let Ok(path) = build_contour(bounds, shape).to_d2d_geometry(device.d2d_factory())
            && let Ok(geometry) = path.cast::<ID2D1Geometry>()
        {
            let _ = surface.set_glass_outline(comp, device, &geometry);
        }
        surface.set_input_area(bounds);
        let style = self.style;
        let (factory, generation) = (device.d2d_factory(), device.generation());
        let Self { geom_cache, paint_cache, .. } = self;
        surface.draw_plate(comp, None, |ctx| {
            // SAFETY: valid device context scaled to DIPs by `Surface::draw_plate`.
            unsafe { ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0)))) };
            let mut dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
            let _ = draw_dock_plate(&mut dc, style, bounds, shape);
        })
    }

    /// Paints the hidden apps (`DockOverflowPanel::Render`): icons 32 with their press motion, a running dot,
    /// clipped 4 inside the top and bottom while scrolled.
    pub fn paint_overflow(&mut self, comp: &WinComp, device: &GraphicsDevice, panel: &mut crate::overflow::OverflowPanel, items: &[&crate::state::DockItem], dark_ink: bool) -> WinResult<()> {
        use crate::overflow::{CELL_HEIGHT, CELL_WIDTH};
        let (factory, generation) = (device.d2d_factory(), device.generation());
        let pixels = crate::paint::icon_pixels(panel.surface.scale());
        let Self { geom_cache, paint_cache, icons, .. } = self;
        let (grid, scroll, presses) = (panel.grid, panel.scroll, &panel.presses);
        panel.surface.draw(comp, |ctx| {
            // SAFETY: valid device context scaled to DIPs by `Surface::draw`.
            unsafe {
                ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0))));
                ctx.PushAxisAlignedClip(&crate::paint::rect(0.0, 4.0, grid.width, grid.height - 4.0), windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_ALIASED);
            }
            let dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
            for (i, item) in items.iter().enumerate() {
                let (x, y) = grid.cell(i, scroll);
                if y > grid.height || y + CELL_HEIGHT < 0.0 {
                    continue;
                }
                let press = presses.get(&i);
                let (grow, fade) = press.map_or((1.0, 1.0), |p| (p.scale.value, p.opacity.value));
                let (centre, middle, size) = (x + CELL_WIDTH / 2.0, y + 22.0, 32.0 * grow);
                if let Some(bitmap) = icons.bitmap(&dc, item, pixels) {
                    let place = crate::paint::rect(centre - size / 2.0, middle - size / 2.0, centre + size / 2.0, middle + size / 2.0);
                    // SAFETY: draw on the live context.
                    unsafe { ctx.DrawBitmap(&bitmap, Some(&place), fade, windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None) };
                }
                if !item.windows.is_empty()
                    && let Ok(dot) = dc.paint_cache.brush(ctx, generation, crate::paint::ink(dark_ink, fade))
                {
                    // SAFETY: fill on the live context.
                    unsafe { ctx.FillEllipse(&crate::paint::ellipse(centre, y + 46.0, 2.0), &dot) };
                }
            }
            // SAFETY: pops the clip pushed above.
            unsafe { ctx.PopAxisAlignedClip() };
        })
    }

    /// Lays out, places and paints the window previews beside their button (`WindowPreviews::Rebuild`); false when
    /// none of the windows is left.
    pub fn build_previews(&mut self, comp: &mut WinComp, device: &GraphicsDevice, previews: &mut crate::preview::WindowPreviews, edge: Edge) -> WinResult<bool> {
        use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect};
        let anchor = previews.anchor();
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: monitor lookup with an initialised info block.
        let monitor = unsafe {
            let monitor = MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST);
            let _ = GetMonitorInfoW(monitor, &mut info);
            monitor
        };
        previews.surface.use_monitor_dpi(monitor);
        let scale = previews.surface.scale();
        let work = info.rcWork;
        if !previews.rebuild((work.right - work.left) as f32 / scale) {
            return Ok(false);
        }
        let width = previews.layout.width;
        let (w, h) = ((width * scale).round() as i32, (crate::preview::HEIGHT * scale).round() as i32);
        let placed = crate::overflow::beside(&anchor, w, h, &work, edge, (12.0 * scale).round() as i32);
        let surface = &mut previews.surface;
        surface.place(comp, placed.left, placed.top, w, h)?;
        let bounds = Rect::from_xywh(0.0, 0.0, width, crate::preview::HEIGHT);
        let shape = CornerShape::g2(crate::preview::RADIUS);
        if let Ok(path) = build_contour(bounds, shape).to_d2d_geometry(device.d2d_factory())
            && let Ok(geometry) = path.cast::<ID2D1Geometry>()
        {
            let _ = surface.set_glass_outline(comp, device, &geometry);
        }
        surface.set_input_area(bounds);
        let style = self.style;
        let (factory, generation) = (device.d2d_factory(), device.generation());
        {
            let Self { geom_cache, paint_cache, .. } = self;
            surface.draw_plate(comp, None, |ctx| {
                // SAFETY: valid device context scaled to DIPs by `Surface::draw_plate`.
                unsafe { ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0)))) };
                let mut dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
                // A panel's glass (`GlassPlate` with its edge), as the C++ popup's arrival glass.
                let _ = otb_theme::draw_glass_plate(&mut dc, style, bounds, shape, true);
            })?;
        }
        surface.set_plate_opacity(1.0);
        surface.set_backdrop_opacity(1.0);
        surface.set_content_motion(1.0, 1.0, 0.5, 1.0, 0.0);
        self.paint_previews(comp, device, previews)?;
        previews.surface.show(comp)?;
        previews.update_thumbnails();
        Ok(true)
    }

    /// The previews' words and tiles (`WindowPreviews::Render`): the app's name, ‹ › with pages, each tile's title
    /// and close key over a #383D3A well the live thumbnail covers.
    pub fn paint_previews(&mut self, comp: &WinComp, device: &GraphicsDevice, previews: &mut crate::preview::WindowPreviews) -> WinResult<()> {
        use otb_widgets::text::{TextAlign, TextFormatCache, draw_text};
        let style = self.style;
        let (generation, write) = (device.generation(), device.write_factory());
        let Self { paint_cache, icons, .. } = self;
        let formats = icons.formats.get_or_insert_with(|| TextFormatCache::new(write));
        let crate::preview::WindowPreviews { surface, layout, tiles, name, hover_tile, hover_close, hover_key, .. } = previews;
        let text = otb_theme::text_color(style, 1.0);
        let width = layout.width;
        surface.draw(comp, |ctx| {
            // SAFETY: valid device context scaled to DIPs by `Surface::draw`.
            unsafe { ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0)))) };
            let _ = (|| -> WinResult<()> {
                let rr = |r: [f32; 4]| Rect::from_ltrb(r[0], r[1], r[2], r[3]);
                let heading = formats.message(write, 13.0, 400, TextAlign::Leading, false)?;
                draw_text(ctx, paint_cache, generation, name, &heading, Rect::from_ltrb(15.0, 9.0, width - 95.0, 31.0), text)?;
                let fill = |paint_cache: &mut otb_theme::PaintCache, r: [f32; 4], radius: f32, colour: Color| -> WinResult<()> {
                    let brush = paint_cache.brush(ctx, generation, colour)?;
                    // SAFETY: fill on the live context.
                    unsafe { ctx.FillRoundedRectangle(&crate::paint::rounded(crate::paint::rect(r[0], r[1], r[2], r[3]), radius), &brush) };
                    Ok(())
                };
                if layout.pages > 1 {
                    let keys = formats.message(write, 15.0, 400, TextAlign::Center, false)?;
                    for (r, glyph, enabled, hot) in [(layout.back, "‹", layout.page > 0, *hover_key == 2), (layout.next, "›", layout.page + 1 < layout.pages, *hover_key == 3)] {
                        if hot && enabled {
                            fill(paint_cache, r, 8.0, otb_theme::wash_color(style, 0.1))?;
                        }
                        draw_text(ctx, paint_cache, generation, glyph, &keys, rr(r), otb_theme::text_color(style, if enabled { 1.0 } else { 0.4 }))?;
                    }
                }
                let title = formats.message(write, 11.0, 400, TextAlign::Leading, false)?;
                for (i, (tile, rects)) in tiles.iter().zip(&layout.tiles).enumerate() {
                    let b = rects.boxed;
                    let hot = *hover_tile == Some(i);
                    if hot {
                        fill(paint_cache, [b[0], b[1] + 26.0, b[2], b[3]], 10.0, otb_theme::wash_color(style, 0.08))?;
                    }
                    draw_text(ctx, paint_cache, generation, &tile.title, &title, Rect::from_ltrb(b[0] + 5.0, b[1] + 3.0, b[2] - 31.0, b[1] + 23.0), text)?;
                    if hot && *hover_close {
                        fill(paint_cache, rects.close, 12.0, otb_theme::wash_color(style, 0.12))?;
                    }
                    // The close glyph: an X 12 across in the key's middle.
                    let c = rects.close;
                    let (cx, cy) = ((c[0] + c[2]) / 2.0, (c[1] + c[3]) / 2.0);
                    let ink = paint_cache.brush(ctx, generation, text)?;
                    // SAFETY: lines on the live context.
                    unsafe {
                        ctx.DrawLine(windows_numerics::Vector2 { X: cx - 3.0, Y: cy - 3.0 }, windows_numerics::Vector2 { X: cx + 3.0, Y: cy + 3.0 }, &ink, 1.2, None);
                        ctx.DrawLine(windows_numerics::Vector2 { X: cx + 3.0, Y: cy - 3.0 }, windows_numerics::Vector2 { X: cx - 3.0, Y: cy + 3.0 }, &ink, 1.2, None);
                    }
                    fill(paint_cache, rects.image, crate::preview::RADIUS, Color::from_rgba8(0x38, 0x3D, 0x3A, 0xFF))?;
                }
                Ok(())
            })();
        })
    }

    /// Moves the ghost to stay centred on `at`.
    pub fn move_ghost(&mut self, comp: &WinComp, at: windows::Win32::Foundation::POINT) -> WinResult<()> {
        let scale = self.apps.scale();
        let size = (42.0 * scale + 0.5) as i32;
        match self.ghost.as_mut() {
            Some(ghost) => ghost.place(comp, at.x - size / 2, at.y - size / 2, size, size),
            None => Ok(()),
        }
    }

    pub fn hide_ghost(&mut self) {
        if let Some(ghost) = self.ghost.as_mut() {
            ghost.hide();
        }
    }

    /// Routes a piece's window messages (pointer input) to `handler`.
    pub fn set_message_handler(&mut self, piece: Piece, handler: Option<otb_gfx::surface::MessageHandler>) {
        self.surface_mut(piece).set_message_handler(handler);
    }

    /// True once after the icon worker delivered a picture the apps row was missing; the owner paints again.
    pub fn forget_icon(&mut self, key: &str) {
        self.icons.forget(key);
    }

    pub fn icons_arrived(&self) -> bool {
        self.icons.take_arrived()
    }

    /// How present the pieces are while the dock slides in or away (`Dock::ApplyPresence`): `presence` 1 is in place
    /// and opaque, 0 is 8 DIPs toward the screen edge and transparent. `boxes` are the pieces' places when present.
    pub fn apply_presence(&self, boxes: &[(Piece, RECT); 3], presence: f32, edge: Edge) {
        let scale = self.apps.scale();
        // Toward the edge the dock sits on.
        let shift = ((1.0 - presence) * 8.0 * scale + 0.5) as i32;
        let (dx, dy) = match edge {
            Edge::Left => (-shift, 0),
            Edge::Right => (shift, 0),
            Edge::Top => (0, -shift),
            Edge::Bottom => (0, shift),
        };
        for (piece, rect) in boxes {
            let surface = self.surface(*piece);
            // SAFETY: moves this dock's own window without resizing or reordering it.
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                    surface.hwnd(),
                    None,
                    rect.left + dx,
                    rect.top + dy,
                    0,
                    0,
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                )
            };
            surface.set_content_motion(presence, 1.0, 0.5, 0.5, 0.0);
            surface.set_plate_opacity(presence);
        }
    }

    /// Backdrop opacity follows the presence too (needs `&mut`).
    pub fn set_backdrop_presence(&mut self, presence: f32) {
        for piece in [&mut self.start, &mut self.apps, &mut self.status] {
            piece.set_backdrop_opacity(presence);
        }
    }

    /// Shows the pieces again where they were placed (after an auto-hide).
    pub fn show_pieces(&mut self, comp: &WinComp) -> WinResult<()> {
        if self.dex {
            return self.apps.show(comp);
        }
        for piece in [&mut self.start, &mut self.apps, &mut self.status] {
            piece.show(comp)?;
        }
        Ok(())
    }

    pub fn hide(&mut self) {
        self.start.hide();
        self.apps.hide();
        self.status.hide();
    }
}

/// A replacing dock's start `at` (left or top, `length` across) kept out of the work area: on the far side of its edge
/// `work` (the bottom or right edge when `far`), and on the monitor (`screen` is the monitor's same edge). Until the
/// dock's own band is reserved the gap gives way, so no window ever lies under the dock (plan §9.9).
fn clear_of(at: i32, length: i32, work: i32, screen: i32, far: bool) -> i32 {
    if far { at.max(work).min(screen - length) } else { at.min(work - length).max(screen) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{ClockMode, DockInputs, PowerSlot};

    #[test]
    fn boxes_sit_on_the_work_area_bottom_and_scale_with_dpi() {
        let inputs = DockInputs {
            screen_width: 1440.0,
            edge: Edge::Bottom,
            dex: false,
            edge_gap: 12.0,
            start_gap: 12.0,
            search_button: true,
            desktops_button: true,
            apps_left: false,
            unpinned: vec![false; 4],
            forced_capacity: None,
            media_space: 0.0,
            media_inside: 0.0,
            duo_status: false,
            power: PowerSlot::Battery,
            clock_mode: ClockMode::Both,
            clock_widest: 90.0,
            input_width: 0.0,
            desktop_strip: false,
            extras: 0,
        };
        let layout = DockLayout::compute(&inputs, |_, _| 0.0);
        let monitor = RECT { left: 100, top: 0, right: 1540, bottom: 960 };
        let work = RECT { left: 100, top: 0, right: 1540, bottom: 920 };
        let m = DockMetrics { monitor, work, replace: false, edge: Edge::Bottom, spacing: 12.0, auto_hide: false };
        let boxes = DockSurfaces::boxes(&layout, &m, 1.0);
        let apps = boxes[1].1;
        assert_eq!((apps.bottom, apps.bottom - apps.top), (920 - 12, 44));
        let start = boxes[0].1;
        assert_eq!((start.top, start.right - start.left), (apps.top + 2, 40));
        assert_eq!(start.left, 100 + layout.start_x.round() as i32);
        // Replace mode floats from the monitor edge once its band (dock + both gaps) is clear; 2x DPI doubles every
        // pixel size.
        let m2 = DockMetrics { replace: true, work: RECT { bottom: 960 - 112, ..work }, ..m };
        let boxes2 = DockSurfaces::boxes(&layout, &m2, 2.0);
        assert_eq!(boxes2[1].1.bottom, 960 - 24);
        assert_eq!(boxes2[1].1.bottom - boxes2[1].1.top, 88);
        // At the top the dock hangs below the edge.
        let m3 = DockMetrics { edge: Edge::Top, ..m };
        assert_eq!(DockSurfaces::boxes(&layout, &m3, 1.0)[1].1.top, 12);
        // On a side: 12 from the edge (inside the work area), pieces down the height at the side layout's places.
        let side = DockLayout::compute(&DockInputs { screen_width: 960.0, edge: Edge::Left, ..inputs }, |_, _| 0.0);
        let work_left = RECT { left: 160, ..work };
        let left = DockSurfaces::boxes(&side, &DockMetrics { edge: Edge::Left, work: work_left, ..m }, 1.0);
        assert_eq!((left[1].1.left, left[1].1.right - left[1].1.left), (160 + 12, 44));
        assert_eq!((left[1].1.top, left[1].1.bottom - left[1].1.top), (side.apps_x.round() as i32, side.apps_width.round() as i32));
        assert_eq!((left[0].1.left, left[2].1.top), (160 + 14, side.status_x.round() as i32));
        let below = DockSurfaces::boxes(&side, &DockMetrics { edge: Edge::Left, work: RECT { top: 40, ..work_left }, ..m }, 1.0);
        assert_eq!(below[1].1.top, 40 + side.apps_x.round() as i32, "down from the work area's top");
        let right = DockSurfaces::boxes(&side, &DockMetrics { edge: Edge::Right, replace: true, work: RECT { right: 1540 - 112, ..work }, ..m }, 2.0);
        assert_eq!((right[1].1.right, right[1].1.right - right[1].1.left), (1540 - 24, 88));
    }

    /// Replace mode never puts the dock over the work area (the field report: 100 %, the hidden taskbar keeping 48 px,
    /// the dock 12 + 44 hid the bottom 8 px of maximised windows). Until its own band is reserved the gap gives way;
    /// with it, the dock floats 12 from the edge as C++. Every edge and Dex alike.
    #[test]
    fn a_replacing_dock_stays_out_of_the_work_area() {
        let inputs = DockInputs {
            screen_width: 1440.0,
            edge: Edge::Bottom,
            dex: false,
            edge_gap: 12.0,
            start_gap: 12.0,
            search_button: true,
            desktops_button: true,
            apps_left: false,
            unpinned: vec![false; 4],
            forced_capacity: None,
            media_space: 0.0,
            media_inside: 0.0,
            duo_status: false,
            power: PowerSlot::Battery,
            clock_mode: ClockMode::Both,
            clock_widest: 90.0,
            input_width: 0.0,
            desktop_strip: false,
            extras: 0,
        };
        let layout = DockLayout::compute(&inputs, |_, _| 0.0);
        let monitor = RECT { left: 0, top: 0, right: 1440, bottom: 960 };
        let taskbar = RECT { bottom: 912, ..monitor };
        let m = DockMetrics { monitor, work: taskbar, replace: true, edge: Edge::Bottom, spacing: 12.0, auto_hide: false };
        let outside = |boxes: [(Piece, RECT); 3], work: RECT| boxes.iter().all(|(_, b)| b.top >= work.bottom || b.bottom <= work.top || b.left >= work.right || b.right <= work.left);
        let before = DockSurfaces::boxes(&layout, &m, 1.0);
        assert!(outside(before, taskbar), "{before:?}");
        assert_eq!(before[1].1.bottom, 956);
        // The band: 68 needed, 48 kept by the taskbar → 20 more; then 12 from the edge.
        let needed = DockSurfaces::needed_band(&layout, &m, 1.0);
        assert_eq!(crate::band::own_band(needed, 48, 0, false), 20);
        let reserved = RECT { bottom: 960 - 68, ..monitor };
        let after = DockSurfaces::boxes(&layout, &DockMetrics { work: reserved, ..m }, 1.0);
        assert!(outside(after, reserved));
        assert_eq!((after[1].1.top, after[1].1.bottom), (904, 948));
        // Top, both sides and Dex with their bands reserved.
        let top = RECT { top: 68, ..monitor };
        assert!(outside(DockSurfaces::boxes(&layout, &DockMetrics { edge: Edge::Top, work: top, ..m }, 1.0), top));
        let side = DockLayout::compute(&DockInputs { screen_width: 960.0, edge: Edge::Left, ..inputs.clone() }, |_, _| 0.0);
        for (edge, work) in [(Edge::Left, RECT { left: 68, ..taskbar }), (Edge::Right, RECT { right: 1440 - 68, ..taskbar })] {
            let boxes = DockSurfaces::boxes(&side, &DockMetrics { edge, work, ..m }, 1.0);
            assert!(outside(boxes, work), "{edge:?} {boxes:?}");
        }
        let dex = DockLayout::compute(&DockInputs { dex: true, ..inputs }, |_, _| 0.0);
        if dex.dex_left.is_some() {
            assert!(outside(DockSurfaces::boxes(&dex, &m, 1.0), taskbar));
        }
        // Hiding itself (Windows' auto-hide on: the work area is the whole screen, no band) it keeps its 12 DIP gap.
        let floating = DockSurfaces::boxes(&layout, &DockMetrics { work: monitor, auto_hide: true, ..m }, 1.0);
        assert_eq!((floating[1].1.top, floating[1].1.bottom), (904, 948));
        let floating2 = DockSurfaces::boxes(&layout, &DockMetrics { work: monitor, auto_hide: true, ..m }, 2.0);
        assert_eq!(floating2[1].1.bottom, 960 - 24);
    }
}

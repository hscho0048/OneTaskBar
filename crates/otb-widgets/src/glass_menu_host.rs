//! Window host for the Glass95/G2 context menu: a modal `TrackPopupMenu(TPM_RETURNCMD)`-style runner
//! (`native/src/ui/GlassMenu.cpp:121-381`, §9 Phase 3 #3).
//!
//! * [`MenuSession`] is the pure interaction state machine (hover, submenu delay, click, Escape).
//! * [`GlassMenuHost::run`] shows two glass [`Surface`] levels (menu + submenu), pumps its own message loop and
//!   returns the chosen id or `0` when dismissed (press elsewhere, Escape, Alt, Win).
//!
//! Mouse/keyboard hooks and surface handlers only enqueue events; every state change happens in the loop, so no
//! callback re-enters the session while it is borrowed.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use otb_core::{Point, Rect};
use otb_gfx::{GraphicsDevice, Surface, WinComp};
use otb_theme::{
    DrawCtx, GeometryCache, GlyphPathCache, PaintCache, ThemeStyle, build_contour, to_d2d_color,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::ID2D1Geometry;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, GetWindowRect, HC_ACTION, KBDLLHOOKSTRUCT, KillTimer, MSG,
    MSLLHOOKSTRUCT, PostMessageW, PostQuitMessage, SPI_GETMENUSHOWDELAY, SetTimer, SetWindowsHookExW,
    SystemParametersInfoW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_NULL,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSKEYDOWN, WM_TIMER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::core::Interface;

use crate::glass_menu::{GlassMenuItem, GlassMenuLayout, MENU_PADDING, MENU_ROW_MARGIN, draw_glass_menu};
use crate::text::{TextAlign, TextFormatCache, measure_text_width};

const SUBMENU_TIMER: usize = 1;
const WM_MOUSELEAVE: u32 = 0x02A3;
const MENU_GAP: f32 = 10.0;

// ---------------------------------------------------------------------------------------------
// Pure interaction state machine
// ---------------------------------------------------------------------------------------------

/// What the runner must do with the submenu hover timer after a pointer move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerCmd {
    None,
    Arm,
    Kill,
}

/// Result of a button release on a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickAction {
    None,
    OpenSubmenu(usize),
    Chosen,
}

/// Result of the submenu delay timer firing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerAction {
    None,
    OpenSubmenu(usize),
    CloseSubmenu,
}

/// Hover/submenu/choice state shared by the main menu (level 0) and its submenu (level 1).
#[derive(Debug, Clone)]
pub struct MenuSession {
    main: Vec<GlassMenuItem>,
    pub hover: [Option<usize>; 2],
    pub open_parent: Option<usize>,
    pub pending_parent: Option<usize>,
    pub chosen: i32,
    pub done: bool,
}

impl MenuSession {
    pub fn new(items: Vec<GlassMenuItem>) -> Self {
        Self { main: items, hover: [None, None], open_parent: None, pending_parent: None, chosen: 0, done: false }
    }

    /// Items shown by `level` (the submenu level lists the open parent's children).
    pub fn items(&self, level: usize) -> &[GlassMenuItem] {
        if level == 0 {
            return &self.main;
        }
        self.open_parent.and_then(|p| self.main.get(p)).map_or(&[][..], |i| i.children.as_slice())
    }

    /// Pointer moved to `row` of `level`. Returns `(needs_redraw, timer command)`.
    pub fn on_move(&mut self, level: usize, row: Option<usize>) -> (bool, TimerCmd) {
        if self.hover[level] == row {
            return (false, TimerCmd::None);
        }
        self.hover[level] = row;
        let mut cmd = TimerCmd::None;
        if level == 0 {
            cmd = TimerCmd::Kill;
            self.pending_parent = None;
            if let Some(r) = row
                && Some(r) != self.open_parent
            {
                self.pending_parent = Some(r);
                // A plain row only needs the delay to close an open submenu.
                if !self.main[r].children.is_empty() || self.open_parent.is_some() {
                    cmd = TimerCmd::Arm;
                }
            }
        }
        (true, cmd)
    }

    pub fn on_leave(&mut self, level: usize) -> bool {
        self.hover[level].take().is_some()
    }

    pub fn on_timer(&mut self) -> TimerAction {
        let pending = self.pending_parent.take();
        match pending {
            Some(p) if self.hover[0] == Some(p) => {
                if self.main.get(p).is_some_and(|i| i.children.is_empty()) {
                    TimerAction::CloseSubmenu
                } else {
                    TimerAction::OpenSubmenu(p)
                }
            }
            _ => TimerAction::None,
        }
    }

    pub fn on_release(&mut self, level: usize, row: Option<usize>) -> ClickAction {
        let Some(row) = row else {
            return ClickAction::None;
        };
        let Some(item) = self.items(level).get(row) else {
            return ClickAction::None;
        };
        if !item.enabled || item.is_separator() {
            return ClickAction::None;
        }
        if level == 0 && !item.children.is_empty() {
            return ClickAction::OpenSubmenu(row);
        }
        self.chosen = item.id;
        self.done = true;
        ClickAction::Chosen
    }

    /// Opens `parent`'s submenu; `false` if it has none, is disabled, or is already open.
    pub fn open_submenu(&mut self, parent: usize) -> bool {
        let ok = self.main.get(parent).is_some_and(|i| i.enabled && !i.children.is_empty());
        if !ok || self.open_parent == Some(parent) {
            return false;
        }
        self.open_parent = Some(parent);
        self.hover[1] = None;
        true
    }

    pub fn close_submenu(&mut self) -> bool {
        self.hover[1] = None;
        self.open_parent.take().is_some()
    }

    /// Escape closes the submenu first (WPF), then dismisses the menu.
    pub fn on_escape(&mut self) -> bool {
        if self.close_submenu() {
            return true;
        }
        self.done = true;
        false
    }
}

// ---------------------------------------------------------------------------------------------
// Win32 plumbing
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum Event {
    Move { level: usize, x: f32, y: f32 },
    Leave { level: usize },
    Up { level: usize, x: f32, y: f32 },
    Timer,
    Escape,
    Dismiss,
}

#[derive(Default)]
struct Shared {
    events: RefCell<VecDeque<Event>>,
    rects: Cell<[Option<RECT>; 2]>,
    swallow_up: Cell<bool>,
    wake: Cell<isize>,
}

impl Shared {
    fn push(&self, e: Event) {
        self.events.borrow_mut().push_back(e);
        let wake = self.wake.get();
        if wake != 0 {
            // SAFETY: wakes the loop's `GetMessageW`; a stale handle only makes the post fail.
            unsafe {
                let _ = PostMessageW(Some(HWND(wake as *mut _)), WM_NULL, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn contains(&self, p: POINT) -> bool {
        self.rects.get().iter().flatten().any(|r| p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom)
    }
}

thread_local! {
    static ACTIVE: RefCell<Option<Rc<Shared>>> = const { RefCell::new(None) };
}

/// True while a menu shows and `point` (screen pixels) is on it (`glass_menu::Contains`).
pub fn contains(point: POINT) -> bool {
    ACTIVE.with(|a| a.borrow().as_ref().is_some_and(|s| s.contains(point)))
}

/// Dismisses a showing menu; `run` then returns `0` (`glass_menu::Cancel`).
pub fn cancel() {
    if let Some(shared) = ACTIVE.with(|a| a.borrow().clone()) {
        shared.push(Event::Dismiss);
    }
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32
        && lparam.0 != 0
        && let Some(shared) = ACTIVE.with(|a| a.borrow().clone())
    {
        // SAFETY: `lparam` is a valid `MSLLHOOKSTRUCT` for `HC_ACTION`.
        let pt = unsafe { (*(lparam.0 as *const MSLLHOOKSTRUCT)).pt };
        let msg = wparam.0 as u32;
        let press = matches!(msg, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN);
        let release = matches!(msg, WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP);
        if press && !shared.contains(pt) {
            // A press elsewhere dismisses the menu and is taken with its release, as Windows menus do.
            shared.swallow_up.set(true);
            shared.push(Event::Dismiss);
            return LRESULT(1);
        }
        if release && shared.swallow_up.replace(false) {
            return LRESULT(1);
        }
    }
    // SAFETY: forwards down the hook chain.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn key_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let msg = wparam.0 as u32;
    if code == HC_ACTION as i32
        && lparam.0 != 0
        && (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN)
        && let Some(shared) = ACTIVE.with(|a| a.borrow().clone())
    {
        // SAFETY: `lparam` is a valid `KBDLLHOOKSTRUCT` for `HC_ACTION`.
        let vk = unsafe { (*(lparam.0 as *const KBDLLHOOKSTRUCT)).vkCode };
        match vk {
            0x1B => {
                shared.push(Event::Escape);
                return LRESULT(1);
            }
            0x12 | 0x5B | 0x5C => shared.push(Event::Dismiss), // Alt / Win: dismiss, key still passes
            _ => {}
        }
    }
    // SAFETY: forwards down the hook chain.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn get_x(l: isize) -> f32 {
    f32::from(l as i16)
}

fn get_y(l: isize) -> f32 {
    f32::from((l >> 16) as i16)
}

/// Pixel scale of the monitor containing `at`.
fn scale_at(at: POINT) -> (f32, windows::Win32::Graphics::Gdi::HMONITOR) {
    // SAFETY: monitor queries with initialised locals.
    unsafe {
        let monitor = MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST);
        let (mut x, mut y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        (x as f32 / 96.0, monitor)
    }
}

fn monitor_rect(monitor: windows::Win32::Graphics::Gdi::HMONITOR) -> RECT {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: `info.cbSize` is set.
    unsafe {
        let _ = GetMonitorInfoW(monitor, &mut info);
    }
    info.rcMonitor
}

/// Pixel origin of a level of `size` px opening at (`x`,`top`), kept on the monitor `area` (`GlassMenu.cpp:137-147`).
/// With `flip_left_from` set, a level that overflows on the right opens left of that edge instead of being clamped.
pub fn clamp_to_monitor(area: RECT, x: i32, top: i32, size: (i32, i32), flip_left_from: Option<i32>) -> (i32, i32) {
    let (pw, ph) = size;
    let mut x = x;
    let mut top = top;
    if x + pw > area.right {
        x = flip_left_from.map_or(area.right - pw, |edge| edge - pw);
    }
    if top + ph > area.bottom {
        top = area.bottom - ph;
    }
    (x.clamp(area.left, area.left.max(area.right - pw)), top.clamp(area.top, area.top.max(area.bottom - ph)))
}

struct Level {
    surface: Surface,
    layout: Option<GlassMenuLayout>,
    scale: Rc<Cell<f32>>,
}

/// Owns the two reusable glass surfaces and the drawing caches; one per UI thread.
pub struct GlassMenuHost {
    spare: [Option<Surface>; 2],
    formats: TextFormatCache,
    geom_cache: GeometryCache,
    paint_cache: PaintCache,
    glyph_cache: GlyphPathCache,
    style: ThemeStyle,
}

impl GlassMenuHost {
    pub fn new(device: &GraphicsDevice, style: ThemeStyle) -> Self {
        Self {
            spare: [None, None],
            formats: TextFormatCache::new(device.write_factory()),
            geom_cache: GeometryCache::new(32),
            paint_cache: PaintCache::new(32, 16),
            glyph_cache: GlyphPathCache::default(),
            style,
        }
    }

    /// Drops the cached surfaces (call when the menu has not been used for a while).
    pub fn release(&mut self) {
        self.spare = [None, None];
    }

    fn measure(&mut self, device: &GraphicsDevice, items: &[GlassMenuItem]) -> windows::core::Result<GlassMenuLayout> {
        let write = device.write_factory();
        let fmt = self.formats.message(write, 13.0, 400, TextAlign::Leading, false)?;
        Ok(GlassMenuLayout::measure(items, self.style, |t| measure_text_width(write, &fmt, t)))
    }

    #[allow(clippy::too_many_arguments)]
    fn render(
        &mut self,
        comp: &WinComp,
        device: &GraphicsDevice,
        level: &mut Level,
        items: &[GlassMenuItem],
        hover: Option<usize>,
        open_parent: Option<usize>,
    ) {
        let Some(layout) = level.layout.as_ref() else {
            return;
        };
        let (write, factory, generation) = (device.write_factory(), device.d2d_factory(), device.generation());
        let (formats, geom_cache, paint_cache, glyphs, style) =
            (&mut self.formats, &mut self.geom_cache, &mut self.paint_cache, &mut self.glyph_cache, self.style);
        let _ = level.surface.draw(comp, |ctx| {
            // SAFETY: valid device context scaled to DIPs by `Surface::draw`.
            unsafe { ctx.Clear(Some(&to_d2d_color(otb_core::Color::from_rgba8(0, 0, 0, 0)))) };
            let mut dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
            let _ = draw_glass_menu(&mut dc, write, formats, style, Point::new(0.0, 0.0), items, layout, hover, open_parent, glyphs);
        });
    }

    /// Places, clips and shows one level; returns its window rect in pixels.
    #[allow(clippy::too_many_arguments)]
    fn show_level(
        &mut self,
        comp: &mut WinComp,
        device: &GraphicsDevice,
        level: &mut Level,
        items: &[GlassMenuItem],
        origin: (i32, i32),
        anchor: POINT,
        flip_left_from: Option<i32>,
    ) -> Option<RECT> {
        let layout = level.layout.as_ref()?;
        let (w_dip, h_dip) = (layout.width, layout.height);
        let shape = layout.outer_shape;
        let (scale, monitor) = scale_at(anchor);
        level.surface.use_monitor_dpi(monitor);
        level.scale.set(level.surface.scale());
        let size = ((w_dip * scale + 0.5) as i32, (h_dip * scale + 0.5) as i32);
        let (x, y) = clamp_to_monitor(monitor_rect(monitor), origin.0, origin.1, size, flip_left_from);
        level.surface.place(comp, x, y, size.0, size.1).ok()?;
        let contour = build_contour(Rect::from_xywh(0.0, 0.0, w_dip, h_dip), shape);
        if let Ok(path) = contour.to_d2d_geometry(device.d2d_factory())
            && let Ok(geometry) = path.cast::<ID2D1Geometry>()
        {
            let _ = level.surface.set_glass_outline(comp, device, &geometry);
        }
        level.surface.set_plate_opacity(1.0);
        level.surface.set_backdrop_opacity(1.0);
        self.render(comp, device, level, items, None, None);
        level.surface.show(comp).ok()?;
        let mut rect = RECT::default();
        // SAFETY: the level's window is live.
        unsafe {
            GetWindowRect(level.surface.hwnd(), &mut rect).ok()?;
        }
        Some(rect)
    }

    /// Shows `items` at screen point `at` (pixels) and blocks until one is chosen (returns its id) or the
    /// menu is dismissed (returns `0`). Panels that are open stay open while it shows.
    pub fn run(&mut self, comp: &mut WinComp, device: &GraphicsDevice, items: Vec<GlassMenuItem>, at: POINT) -> i32 {
        if items.is_empty() || ACTIVE.with(|a| a.borrow().is_some()) {
            return 0;
        }
        let shared = Rc::new(Shared::default());
        let mut levels: Vec<Level> = Vec::with_capacity(2);
        for i in 0..2 {
            let surface = match self.spare[i].take() {
                Some(s) => s,
                None => match Surface::new(comp, "One TaskBar \u{b7} menu", false, true) {
                    Ok(s) => s,
                    Err(_) => return 0,
                },
            };
            levels.push(Level { surface, layout: None, scale: Rc::new(Cell::new(1.0)) });
        }
        for (i, level) in levels.iter_mut().enumerate() {
            let (events, scale) = (Rc::clone(&shared), Rc::clone(&level.scale));
            let (hwnd, tracking) = (level.surface.hwnd(), Cell::new(false));
            level.surface.set_message_handler(Some(Box::new(move |msg, wparam, lparam| {
                let (x, y) = (get_x(lparam.0) / scale.get().max(0.01), get_y(lparam.0) / scale.get().max(0.01));
                match msg {
                    WM_MOUSEMOVE => {
                        if !tracking.replace(true) {
                            let mut track = TRACKMOUSEEVENT {
                                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            // SAFETY: requests one `WM_MOUSELEAVE` for this live window.
                            unsafe {
                                let _ = TrackMouseEvent(&mut track);
                            }
                        }
                        events.push(Event::Move { level: i, x, y });
                    }
                    WM_MOUSELEAVE => {
                        tracking.set(false);
                        events.push(Event::Leave { level: i });
                    }
                    WM_LBUTTONUP | WM_RBUTTONUP => {
                        events.push(Event::Up { level: i, x, y });
                        return Some(LRESULT(0));
                    }
                    WM_TIMER if i == 0 && wparam.0 == SUBMENU_TIMER => {
                        events.push(Event::Timer);
                        return Some(LRESULT(0));
                    }
                    _ => {}
                }
                None
            })));
        }

        let mut session = MenuSession::new(items);
        levels[0].layout = self.measure(device, session.items(0)).ok();
        let Some(main_layout) = levels[0].layout.clone() else {
            return self.finish(levels, &shared, 0);
        };
        // Below and right of the point (the template's 10 margin); above or left of it when there is no room.
        let (scale, monitor) = scale_at(at);
        let (pw, ph) = ((main_layout.width * scale + 0.5) as i32, (main_layout.height * scale + 0.5) as i32);
        let gap = (MENU_GAP * scale + 0.5) as i32;
        let area = monitor_rect(monitor);
        let x = if at.x + gap + pw > area.right { at.x - gap - pw } else { at.x + gap };
        let top = if at.y + gap + ph > area.bottom { at.y - gap - ph } else { at.y + gap };
        let main_items = session.items(0).to_vec();
        let Some(main_rect) = self.show_level(comp, device, &mut levels[0], &main_items, (x, top), at, None) else {
            return self.finish(levels, &shared, 0);
        };
        shared.wake.set(levels[0].surface.hwnd().0 as isize);
        shared.rects.set([Some(main_rect), None]);
        ACTIVE.with(|a| *a.borrow_mut() = Some(Rc::clone(&shared)));

        // SAFETY: global low-level hooks on this thread, removed before returning.
        let (mouse, keys) = unsafe {
            (
                SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), None, 0).ok(),
                SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_hook), None, 0).ok(),
            )
        };

        let main_hwnd = levels[0].surface.hwnd();
        let mut quit = None;
        let mut msg = MSG::default();
        while !session.done {
            // SAFETY: standard message loop on the UI thread.
            let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if got.0 <= 0 {
                quit = (got.0 == 0).then_some(msg.wParam.0 as i32);
                break;
            }
            // SAFETY: dispatches to the surface window procedures (which only enqueue events).
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            loop {
                let event = shared.events.borrow_mut().pop_front();
                let Some(event) = event else { break };
                self.apply(event, &mut session, &mut levels, &shared, comp, device, main_hwnd);
            }
        }

        // SAFETY: unhooks what was installed above and clears the submenu timer.
        unsafe {
            if let Some(h) = mouse {
                let _ = UnhookWindowsHookEx(h);
            }
            if let Some(h) = keys {
                let _ = UnhookWindowsHookEx(h);
            }
            let _ = KillTimer(Some(main_hwnd), SUBMENU_TIMER);
        }
        let chosen = session.chosen;
        let code = self.finish(levels, &shared, chosen);
        if let Some(c) = quit {
            // SAFETY: re-posts the quit that ended the loop.
            unsafe { PostQuitMessage(c) };
        }
        code
    }

    fn finish(&mut self, levels: Vec<Level>, _shared: &Shared, chosen: i32) -> i32 {
        ACTIVE.with(|a| *a.borrow_mut() = None);
        for (i, mut level) in levels.into_iter().enumerate() {
            level.surface.hide();
            level.surface.set_message_handler(None);
            self.spare[i] = Some(level.surface);
        }
        chosen
    }

    #[allow(clippy::too_many_arguments)]
    fn apply(
        &mut self,
        event: Event,
        session: &mut MenuSession,
        levels: &mut [Level],
        shared: &Shared,
        comp: &mut WinComp,
        device: &GraphicsDevice,
        main_hwnd: HWND,
    ) {
        match event {
            Event::Dismiss => session.done = true,
            Event::Escape => {
                if session.on_escape() {
                    self.hide_submenu(session, levels, shared, comp, device);
                }
            }
            Event::Move { level, x, y } => {
                let row = levels[level].layout.as_ref().and_then(|l| l.row_at(session.items(level), Point::new(x, y)));
                let (redraw, cmd) = session.on_move(level, row);
                match cmd {
                    TimerCmd::Kill => {
                        // SAFETY: timer on the live main window.
                        unsafe {
                            let _ = KillTimer(Some(main_hwnd), SUBMENU_TIMER);
                        }
                    }
                    TimerCmd::Arm => {
                        let mut delay = 400u32;
                        // SAFETY: `delay` is a valid out-parameter for `SPI_GETMENUSHOWDELAY`.
                        unsafe {
                            let _ = SystemParametersInfoW(
                                SPI_GETMENUSHOWDELAY,
                                0,
                                Some((&raw mut delay).cast()),
                                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                            );
                            let _ = KillTimer(Some(main_hwnd), SUBMENU_TIMER);
                            SetTimer(Some(main_hwnd), SUBMENU_TIMER, delay, None);
                        }
                    }
                    TimerCmd::None => {}
                }
                if redraw {
                    self.redraw(session, levels, comp, device, level);
                }
            }
            Event::Leave { level } => {
                if session.on_leave(level) {
                    self.redraw(session, levels, comp, device, level);
                }
            }
            Event::Up { level, x, y } => {
                let row = levels[level].layout.as_ref().and_then(|l| l.row_at(session.items(level), Point::new(x, y)));
                if let ClickAction::OpenSubmenu(parent) = session.on_release(level, row) {
                    self.show_submenu(session, levels, shared, comp, device, parent);
                }
            }
            Event::Timer => match session.on_timer() {
                TimerAction::OpenSubmenu(p) => self.show_submenu(session, levels, shared, comp, device, p),
                TimerAction::CloseSubmenu => {
                    if session.close_submenu() {
                        self.hide_submenu(session, levels, shared, comp, device);
                    }
                }
                TimerAction::None => {}
            },
        }
    }

    fn redraw(&mut self, session: &MenuSession, levels: &mut [Level], comp: &WinComp, device: &GraphicsDevice, level: usize) {
        let items = session.items(level).to_vec();
        let open = if level == 0 { session.open_parent } else { None };
        self.render(comp, device, &mut levels[level], &items, session.hover[level], open);
    }

    fn hide_submenu(&mut self, session: &MenuSession, levels: &mut [Level], shared: &Shared, comp: &WinComp, device: &GraphicsDevice) {
        levels[1].surface.hide();
        let mut rects = shared.rects.get();
        rects[1] = None;
        shared.rects.set(rects);
        self.redraw(session, levels, comp, device, 0);
    }

    fn show_submenu(
        &mut self,
        session: &mut MenuSession,
        levels: &mut [Level],
        shared: &Shared,
        comp: &mut WinComp,
        device: &GraphicsDevice,
        parent: usize,
    ) {
        if !session.open_submenu(parent) {
            return;
        }
        let items = session.items(1).to_vec();
        levels[1].layout = self.measure(device, &items).ok();
        let (Some(main_rect), Some(row)) = (
            shared.rects.get()[0],
            levels[0].layout.as_ref().and_then(|l| l.rows.get(parent).copied()),
        ) else {
            return;
        };
        let scale = levels[0].scale.get();
        let width = levels[0].layout.as_ref().map_or(0.0, |l| l.width);
        // Beside the row (overlapping the padding), first row level with the parent; left when no room.
        let x = main_rect.left + ((width - 2.0) * scale) as i32;
        let top = main_rect.top + ((row.top - MENU_PADDING - MENU_ROW_MARGIN) * scale) as i32;
        let anchor = POINT { x: main_rect.right, y: main_rect.top };
        let flip = main_rect.left + (2.0 * scale) as i32;
        let (mut_levels, _) = levels.split_at_mut(2);
        let sub = &mut mut_levels[1];
        if let Some(rect) = self.show_level(comp, device, sub, &items, (x, top), anchor, Some(flip)) {
            let mut rects = shared.rects.get();
            rects[1] = Some(rect);
            shared.rects.set(rects);
        }
        self.redraw(session, levels, comp, device, 0);
        self.redraw(session, levels, comp, device, 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<GlassMenuItem> {
        let mut parent = GlassMenuItem::action(10, "More");
        parent.children = vec![GlassMenuItem::action(11, "Child"), GlassMenuItem::separator()];
        let mut disabled = GlassMenuItem::action(5, "Off");
        disabled.enabled = false;
        vec![GlassMenuItem::action(1, "One"), parent, GlassMenuItem::separator(), disabled]
    }

    #[test]
    fn hover_timer_and_submenu_flow() {
        let mut s = MenuSession::new(items());
        // Plain row with no submenu open needs no delay.
        assert_eq!(s.on_move(0, Some(0)), (true, TimerCmd::Kill));
        assert_eq!(s.on_move(0, Some(0)), (false, TimerCmd::None));
        // Submenu parent arms the delay; the timer then opens it.
        assert_eq!(s.on_move(0, Some(1)), (true, TimerCmd::Arm));
        assert_eq!(s.on_timer(), TimerAction::OpenSubmenu(1));
        assert!(s.open_submenu(1));
        assert!(!s.open_submenu(1), "already open");
        assert_eq!(s.items(1).len(), 2);
        // With a submenu open, hovering a plain row arms the delay to close it.
        assert_eq!(s.on_move(0, Some(0)), (true, TimerCmd::Arm));
        assert_eq!(s.on_timer(), TimerAction::CloseSubmenu);
        // Timer for a row the pointer already left does nothing.
        s.on_move(0, Some(1));
        s.on_move(0, None);
        assert_eq!(s.on_timer(), TimerAction::None);
    }

    #[test]
    fn click_choice_disabled_and_escape_order() {
        let mut s = MenuSession::new(items());
        assert_eq!(s.on_release(0, Some(3)), ClickAction::None, "disabled row");
        assert_eq!(s.on_release(0, Some(2)), ClickAction::None, "separator");
        assert_eq!(s.on_release(0, Some(1)), ClickAction::OpenSubmenu(1));
        assert!(s.open_submenu(1));
        assert!(s.on_escape(), "first Escape closes the submenu");
        assert!(!s.done);
        assert!(!s.on_escape());
        assert!(s.done && s.chosen == 0);

        let mut s = MenuSession::new(items());
        s.open_submenu(1);
        assert_eq!(s.on_release(1, Some(0)), ClickAction::Chosen);
        assert_eq!((s.chosen, s.done), (11, true));
    }

    #[test]
    fn placement_flips_or_clamps_to_the_monitor() {
        let area = RECT { left: 0, top: 0, right: 1000, bottom: 800 };
        assert_eq!(clamp_to_monitor(area, 100, 100, (200, 300), None), (100, 100));
        assert_eq!(clamp_to_monitor(area, 900, 100, (200, 300), None), (800, 100), "clamped right");
        assert_eq!(clamp_to_monitor(area, 900, 100, (200, 300), Some(850)), (650, 100), "flipped left of the parent");
        assert_eq!(clamp_to_monitor(area, 100, 700, (200, 300), None), (100, 500), "clamped bottom");
    }
}

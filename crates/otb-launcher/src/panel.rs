//! What the glass panels share (`native/src/launcher/LauncherPanel.cpp`): a glass window above the dock, buttons
//! that react to the pointer (`Motion.Button`), and closing by a press outside, by losing activation or by Escape.
//! The glass is its own layer, so it stays where it is while the content moves.
//!
//! Three ways in and out:
//! - Launcher (Start, all apps, search): the glass is there at once; the content rises 7 DIP from .985 and fades in
//!   from 15 % over 280 / 200 ms, and sinks back out in 160 ms.
//! - Appear (quick settings and the notification centre): the glass grows from 3 % in at the sides and 8 % lower at
//!   the top in 230 ms (spring .88) while it fades in; the content fades in from 5 % growing from .975.
//! - Rise (the calendar, the pages): the content grows from .965 about its bottom, 12 DIP up in 340 ms and fades in
//!   from 12 % in 135 ms; its rows follow one after another (`RevealRow`).
//!
//! Appear and Rise leave the same way: the content shrinks to .985, sinks 12 DIP and fades in 145 ms. The window
//! wakes the owner only while something moves. With the Fluid look the plate is its field (the slant and three
//! pools of light) with the iridescent rim (`otb_theme::material`). ponytail: the Fluid UI's unfold, the rim's slow turn
//! and the edge refraction; `OpenReplacing` with the quick settings pages.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use otb_core::{Color, Point, Rect};
use otb_gfx::motion::{ButtonPress, Tween, spring_position, swift_position};
use otb_gfx::{GraphicsDevice, Surface, WinComp};
use otb_theme::{CornerShape, DrawCtx, GeometryCache, GlyphPathCache, PaintCache, ThemeStyle, build_contour, draw_card, draw_glass_plate, fill_shape, to_d2d_color};
use otb_widgets::text::{TextAlign, TextFormatCache, draw_text};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_LAYER_OPTIONS1_NONE, D2D1_LAYER_PARAMETERS1, ID2D1Geometry};
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowRect, SetForegroundWindow, WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CANCELMODE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP,
};
use windows::core::{Interface, Result as WinResult};
use windows_numerics::Matrix3x2;

/// A press outside the panel (posted by its hook thread with the point).
const CLOSE: u32 = WM_APP + 52;
/// The content's text field changed (typing, IME): noted by the window procedure, handled on the frame.
const TEXT: u32 = WM_APP + 54;

/// Milliseconds for the text field's caret (`GetTickCount64`).
pub fn now_ms() -> u64 {
    // SAFETY: a plain tick read.
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
}
const APPEAR_SECONDS: f64 = 0.23;
const LEAVE_SECONDS: f64 = 0.145;

type Queue = Rc<RefCell<Vec<(u32, usize, isize)>>>;

/// How long a hidden panel keeps its drawing surfaces (and the hook thread rests) before they are let go.
pub const RELEASE_AFTER: std::time::Duration = std::time::Duration::from_secs(30);

thread_local! {
    /// One outside-press hook for the panels, which open one at a time: switching panels hands it over instead of
    /// installing another (`LauncherPanel::OutsideHook`). With no panel open it rests, and goes after
    /// [`RELEASE_AFTER`] ([`release_hook`]).
    static HOOK: RefCell<(Option<otb_widgets::OutsidePress>, Option<Instant>)> = const { RefCell::new((None, None)) };
}

fn watch_outside(target: HWND, area: RECT) {
    HOOK.with(|h| {
        let mut h = h.borrow_mut();
        h.1 = None;
        match &h.0 {
            Some(press) => press.retarget(target, area),
            None => h.0 = Some(otb_widgets::OutsidePress::start(target, CLOSE, area)),
        }
    });
}

fn unwatch_outside(target: HWND) {
    HOOK.with(|h| {
        let mut h = h.borrow_mut();
        let ours = h.0.as_ref().is_some_and(|p| p.watching()) && HOOK_TARGET.with(|t| t.get()) == target.0 as isize;
        if ours && let Some(press) = &h.0 {
            press.retarget(HWND::default(), RECT::default());
            h.1 = Some(Instant::now());
        }
    });
}

thread_local! {
    static HOOK_TARGET: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

/// Ends the panels' hook now (the owner, before it leaves: never left to a thread-local's drop at process exit).
pub fn shutdown_hook() {
    HOOK.with(|h| *h.borrow_mut() = (None, None));
}

/// The resting hook goes once no panel used it for [`RELEASE_AFTER`]; returns when to look again.
pub fn release_hook(now: Instant) -> Option<Instant> {
    HOOK.with(|h| {
        let mut h = h.borrow_mut();
        let since = h.1?;
        if now.saturating_duration_since(since) >= RELEASE_AFTER {
            *h = (None, None);
            return None;
        }
        Some(since + RELEASE_AFTER)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelStyle {
    Launcher,
    Appear,
    Rise,
}

/// Where the dock is (`style::dockEdge`, `style::DockReserved`): panels keep off its band.
#[derive(Debug, Clone, Copy)]
pub struct DockSide {
    pub monitor: HMONITOR,
    /// 0 left, 1 top, 2 right, 3 bottom.
    pub edge: u8,
    /// The band it takes from its edge, in DIPs.
    pub band: f32,
}

/// The monitor a panel is placed on, in its DIPs.
#[derive(Debug, Clone, Copy)]
pub struct Placing {
    /// The work area less the dock band and the insets.
    pub work: Rect,
    pub screen: (f32, f32),
    /// The monitor's top left in screen pixels, and the scale.
    pub origin: (i32, i32),
    pub scale: f32,
    /// The dock's band and whether it stands at a side (`DockGeometry.Popup`).
    pub band: f32,
    pub vertical: bool,
}

impl Placing {
    /// A rectangle in screen pixels, in the monitor's DIPs.
    pub fn dips(&self, r: RECT) -> Rect {
        let s = self.scale;
        Rect::from_ltrb((r.left - self.origin.0) as f32 / s, (r.top - self.origin.1) as f32 / s, (r.right - self.origin.0) as f32 / s, (r.bottom - self.origin.1) as f32 / s)
    }
}

/// What a panel shows; the host draws the glass and runs the motion.
pub trait PanelContent {
    /// Called before opening: read what the panel shows.
    fn load(&mut self) {}
    /// The preferred size in DIPs; the placement clamps it to the screen.
    fn preferred(&self) -> (f32, f32);
    /// Where the panel goes (`LauncherPlacement.Fit` by default: centred, its bottom on the work area's).
    fn position(&self, size: (f32, f32), at: &Placing) -> Point {
        let work = at.work;
        Point::new(work.left + (work.width() - size.0) / 2.0, work.bottom - size.1)
    }
    /// Whether the place for a bottom dock is mirrored for a dock at the top.
    fn mirrors(&self) -> bool {
        true
    }
    /// Draws the content over the glass; buttons go through [`Painter::press`].
    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()>;
    /// A button was clicked.
    fn pressed(&mut self, id: i32);
    /// While open: when what it shows changes by itself next (the calendar's midnight).
    fn due(&self) -> Option<Instant> {
        None
    }
    /// That time came, or the clock was set or the PC woke: true when it must be drawn again.
    fn time_changed(&mut self) -> bool {
        false
    }
    /// The panel's window, once made: live sources the content watches wake it (`WM_NULL`).
    fn bind(&mut self, _window: HWND) {}
    /// Each frame while open: new states from what it watches; true to draw again.
    fn poll(&mut self) -> bool {
        false
    }
    /// The panel is going (closing or hidden): what it watched is let go.
    fn left(&mut self) {}
    /// The panel's surfaces were let go after it stayed hidden: device pictures the content keeps go too.
    fn released(&mut self) {}
    /// One more message the window takes for the content (a registered one, as the shell hook's), 0 for none.
    fn extra_message(&self) -> u32 {
        0
    }
    /// That message arrived; true when the panel should be drawn again.
    fn extra(&mut self, _w: usize, _l: isize) -> bool {
        false
    }
    /// True for an ordinary window (the settings): it takes the keyboard, shows on the taskbar, others may cover it.
    fn ordinary_window(&self) -> bool {
        false
    }
    /// False for a popup that stays when the user presses elsewhere (a notification's card).
    fn closes_outside(&self) -> bool {
        true
    }
    /// False for a panel that must leave the keyboard where it is (the Alt+Tab strip): it shows without taking it.
    fn activates(&self) -> bool {
        true
    }
    /// True for a sheet over the whole monitor (the overview): no work-area clamp, no dock band, at the corner.
    fn covers_monitor(&self) -> bool {
        false
    }
    /// Pointer messages (panel DIPs) before the buttons see them; true when used (a slider drag).
    fn pointer(&mut self, _message: u32, _at: Point) -> bool {
        false
    }
    /// The wheel (`delta` in 120ths) with the pointer at `at`; true to draw again.
    fn wheel(&mut self, _delta: i16, _at: Point) -> bool {
        false
    }
    /// Its own motion (a card swiped away) by `seconds`; true while it moves.
    fn step(&mut self, _seconds: f64) -> bool {
        false
    }
    /// A right click on a button (`Context`).
    fn context(&mut self, _id: i32) {}
    /// A menu to show now (its items and the screen point), asked after a press or a right click.
    fn take_menu(&mut self) -> Option<(Vec<otb_widgets::glass_menu::GlassMenuItem>, POINT)> {
        None
    }
    /// The menu's choice (0 when it was put away).
    fn menu_chosen(&mut self, _id: i32) {}
    /// After a press: true when the panel should close (an app or a page opened elsewhere).
    fn wants_close(&mut self) -> bool {
        false
    }
    /// A text field the window procedure feeds while it has the keyboard (typing and the IME are answered there and
    /// then; the content hears of a change through [`PanelContent::text_changed`]).
    fn text_field(&self) -> Option<std::rc::Rc<RefCell<otb_widgets::TextField>>> {
        None
    }
    /// Its text field changed.
    fn text_changed(&mut self) {}
    /// A key the text field did not take (arrows, Enter): true when the content used it.
    fn key(&mut self, _vk: u16) -> bool {
        false
    }
    /// Escape: true when the panel used it for something else than closing.
    fn back(&mut self) -> bool {
        false
    }
}

pub struct Panel<C: PanelContent> {
    pub content: C,
    surface: Surface,
    queue: Queue,
    style: PanelStyle,
    radius: f32,
    look: ThemeStyle,
    animations: bool,
    width: f32,
    height: f32,
    /// The panel on screen, in pixels.
    screen: RECT,
    /// Launcher: the content's opacity, scale and shift.
    opacity: Tween,
    scale: Tween,
    shift: Tween,
    /// Appear's glass (0 to 1), the leaving motion and Rise's seconds (negative: not running).
    appear: f64,
    leave: f64,
    rise: f64,
    closing: bool,
    last_frame: Option<Instant>,
    presses: HashMap<i32, ButtonPress>,
    spots: Vec<(Rect, i32)>,
    hover: Option<i32>,
    down: Option<i32>,
    /// Windows whose presses do not count as outside (the dock piece or top bar that opened it).
    owned: Vec<HWND>,
    /// The next opening hangs under the top bar: 1 at its left end, 2 at its right.
    top_next: u8,
    top_side: u8,
    dirty: bool,
    /// The content took the press (a slider): the buttons ignore it until it is let go.
    direct: bool,
    /// Hidden since: the surfaces and caches go after [`RELEASE_AFTER`].
    hidden_at: Option<Instant>,
    /// When the driver is asked to give back what the release freed (a moment after, once the compositor has let
    /// the surfaces go).
    trim_at: Option<Instant>,
    /// The content's menus (`glass_menu::Run`), made at the first one and let go with the surfaces.
    menu: Option<otb_widgets::glass_menu_host::GlassMenuHost>,
    geom_cache: GeometryCache,
    paint_cache: PaintCache,
    glyphs: GlyphPathCache,
    formats: Option<TextFormatCache>,
    painted: u64,
}

impl<C: PanelContent> Panel<C> {
    pub fn new(comp: &WinComp, title: &str, radius: f32, style: PanelStyle, content: C) -> WinResult<Self> {
        let mut surface = Surface::new(comp, title, false, true)?;
        if content.ordinary_window() {
            use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST};
            // SAFETY: this panel's own window, before it is shown.
            unsafe {
                let style = GetWindowLongPtrW(surface.hwnd(), GWL_EXSTYLE);
                let style = (style & !((WS_EX_NOACTIVATE.0 | WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0) as isize)) | WS_EX_APPWINDOW.0 as isize;
                SetWindowLongPtrW(surface.hwnd(), GWL_EXSTYLE, style);
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                    surface.hwnd(),
                    Some(windows::Win32::UI::WindowsAndMessaging::HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_FRAMECHANGED,
                );
            }
        }
        let queue: Queue = Rc::default();
        let sink = Rc::clone(&queue);
        let hwnd = surface.hwnd();
        let mut tracking = false;
        let field = content.text_field();
        let extra = content.extra_message();
        surface.set_message_handler(Some(Box::new(move |msg, w: WPARAM, l: LPARAM| {
            if let Some(field) = &field
                && let Some(out) = otb_widgets::text_field_host::handle_message(&mut field.borrow_mut(), hwnd, msg, w.0, l.0, now_ms())
            {
                if out.changed {
                    sink.borrow_mut().push((TEXT, 0, 0));
                }
                return Some(LRESULT(0));
            }
            match msg {
                WM_MOUSEMOVE if !tracking => {
                    let mut track = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    // SAFETY: leave tracking for the panel's own window.
                    tracking = unsafe { TrackMouseEvent(&mut track) }.is_ok();
                }
                WM_MOUSELEAVE => tracking = false,
                // SAFETY: the press goes on reaching this window until it is let go.
                WM_LBUTTONDOWN => unsafe {
                    SetCapture(hwnd);
                },
                // SAFETY: lets go of the capture taken above.
                WM_LBUTTONUP => unsafe {
                    let _ = ReleaseCapture();
                },
                // WM_CLOSE (Alt+F4, the taskbar's "창 닫기" on an ordinary window) hides the panel: the window stays.
                WM_MOUSEMOVE | WM_RBUTTONUP | WM_MOUSEWHEEL | WM_KEYDOWN | WM_CANCELMODE | CLOSE | windows::Win32::UI::WindowsAndMessaging::WM_CLOSE => {}
                m if extra != 0 && m == extra => {}
                // Activation goes on to the default handling after it is noted.
                WM_ACTIVATE => {
                    sink.borrow_mut().push((msg, w.0, l.0));
                    return None;
                }
                _ => return None,
            }
            sink.borrow_mut().push((msg, w.0, l.0));
            Some(LRESULT(0))
        })));
        let mut content = content;
        content.bind(hwnd);
        Ok(Self {
            content,
            surface,
            queue,
            style,
            radius,
            look: ThemeStyle::default(),
            animations: true,
            width: 0.0,
            height: 0.0,
            screen: RECT::default(),
            opacity: Tween::default(),
            scale: Tween::default(),
            shift: Tween { from: 0.0, to: 0.0, value: 0.0, ..Tween::default() },
            appear: 1.0,
            leave: -1.0,
            rise: -1.0,
            closing: false,
            last_frame: None,
            presses: HashMap::new(),
            spots: Vec::new(),
            hover: None,
            down: None,
            owned: Vec::new(),
            top_next: 0,
            top_side: 0,
            dirty: false,
            direct: false,
            hidden_at: None,
            trim_at: None,
            menu: None,
            geom_cache: GeometryCache::new(32),
            paint_cache: PaintCache::new(16, 8),
            glyphs: GlyphPathCache::new(16),
            formats: None,
            painted: 0,
        })
    }

    /// The panels' look and whether motion runs (`style::Reload`).
    pub fn set_look(&mut self, look: ThemeStyle, animations: bool) {
        self.look = look;
        self.animations = animations;
    }

    pub fn hwnd(&self) -> HWND {
        self.surface.hwnd()
    }

    /// On screen and not on its way out.
    pub fn visible(&self) -> bool {
        self.surface.visible() && !self.closing
    }

    pub fn painted(&self) -> u64 {
        self.painted
    }

    /// The next opening hangs under the top bar: 1 at its left end, 2 at its right (8 DIP in, 30 down).
    pub fn from_top(&mut self, side: u8) {
        self.top_next = side;
    }

    /// Windows whose presses do not count as outside: the dock piece or bar whose key opened the panel (a press on
    /// it toggles the panel instead of closing and opening it again).
    pub fn set_owned(&mut self, owned: Vec<HWND>) {
        self.owned = owned;
    }

    fn on_owned(&self, pt: POINT) -> bool {
        self.owned.iter().any(|w| {
            let mut r = RECT::default();
            // SAFETY: plain window read; a window gone fails it.
            unsafe { GetWindowRect(*w, &mut r) }.is_ok() && pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
        })
    }

    pub fn animating(&self) -> bool {
        self.last_frame.is_some()
    }

    /// The owner's clock changed (`WM_TIMECHANGE`, waking from sleep).
    pub fn time_changed(&mut self) {
        if self.surface.visible() && self.content.time_changed() {
            self.dirty = true;
        }
    }

    /// Its own next wake: the content's while open, the release while hidden with its surfaces kept.
    pub fn next_wake(&self) -> Option<std::time::Duration> {
        let due = if self.surface.visible() { self.content.due() } else { self.hidden_at.map(|at| at + RELEASE_AFTER).or(self.trim_at) };
        Some(due?.saturating_duration_since(Instant::now()))
    }

    /// Hidden for [`RELEASE_AFTER`]: the drawing surfaces and caches are let go (made again at the next opening).
    fn release_idle(&mut self, now: Instant, comp: &WinComp, device: &GraphicsDevice) {
        if self.trim_at.is_some_and(|t| now >= t) {
            // The driver keeps the freed surfaces' memory pooled until asked to give it back (`IDXGIDevice3::Trim`,
            // then the composition device's): without it a full-monitor sheet's surfaces stay counted after release.
            self.trim_at = None;
            device.trim();
            comp.trim();
        }
        let Some(at) = self.hidden_at else { return };
        if now.saturating_duration_since(at) < RELEASE_AFTER || self.surface.visible() {
            return;
        }
        self.hidden_at = None;
        self.menu = None;
        self.surface.release_visuals();
        self.content.released();
        self.geom_cache.clear();
        self.paint_cache.clear();
        self.glyphs.clear();
        self.formats = None;
        self.trim_at = Some(now + std::time::Duration::from_secs(1));
        tracing::debug!(title = %self.title(), "panel surfaces released");
    }

    /// Whether it holds drawing surfaces now.
    pub fn holds_surfaces(&self) -> bool {
        self.surface.backing_allocated()
    }

    /// The content changed outside a press (the owner's data): drawn again on the next frame.
    pub fn repaint(&mut self) {
        self.dirty = true;
    }

    /// Places an open panel again (its content's place changed: a popup moving in its stack).
    pub fn place_again(&mut self, comp: &mut WinComp, device: &GraphicsDevice, dock: DockSide) -> WinResult<()> {
        if !self.visible() {
            return Ok(());
        }
        self.place(comp, device, dock)?;
        self.dirty = true;
        Ok(())
    }

    pub fn toggle(&mut self, comp: &mut WinComp, device: &GraphicsDevice, dock: DockSide) -> WinResult<()> {
        if self.visible() {
            self.close();
            return Ok(());
        }
        self.open(comp, device, dock)
    }

    pub fn open(&mut self, comp: &mut WinComp, device: &GraphicsDevice, dock: DockSide) -> WinResult<()> {
        if self.visible() {
            return Ok(());
        }
        let reopening = self.surface.visible() && self.closing;
        self.closing = false;
        self.leave = -1.0;
        self.top_side = std::mem::take(&mut self.top_next);
        let now = Instant::now();
        if reopening {
            // Turned around on the way back: it goes on from where it stands.
            self.appear = 1.0;
            self.rise = -1.0;
            if self.style == PanelStyle::Launcher {
                self.launcher_in();
            } else {
                self.surface.set_content_motion(1.0, 1.0, 0.5, 0.5, 0.0);
            }
        } else {
            self.content.load();
            self.place(comp, device, dock)?;
            self.presses.clear();
            self.hover = None;
            self.down = None;
            match self.style {
                PanelStyle::Launcher => {
                    // From .985, 7 DIP lower and 15 % opacity.
                    self.opacity = Tween { value: 0.15, ..Tween::default() };
                    self.scale = Tween { value: 0.985, ..Tween::default() };
                    self.shift = Tween { value: 7.0, ..Tween::default() };
                    self.launcher_in();
                }
                PanelStyle::Appear => self.appear = if self.animations { 0.0 } else { 1.0 },
                PanelStyle::Rise => {
                    self.appear = 1.0;
                    self.rise = if self.animations { 0.0 } else { -1.0 };
                }
            }
            self.step(0.0, comp, device);
            self.paint(comp, device)?;
        }
        self.surface.show(comp)?;
        if self.content.activates() {
            // SAFETY: brings the panel's own window forward so it takes Escape and notices losing activation.
            let _ = unsafe { SetForegroundWindow(self.surface.hwnd()) };
        }
        if self.content.closes_outside() {
            HOOK_TARGET.with(|t| t.set(self.surface.hwnd().0 as isize));
            watch_outside(self.surface.hwnd(), self.window_rect());
        }
        self.hidden_at = None;
        self.last_frame = Some(now);
        tracing::debug!(title = %self.title(), "panel open");
        Ok(())
    }

    fn launcher_in(&mut self) {
        let on = self.animations;
        self.opacity.start(1.0, 0.2, 1.0, on);
        self.scale.start(1.0, 0.28, 1.0, on);
        self.shift.start(0.0, 0.28, 1.0, on);
    }

    pub fn close(&mut self) {
        if !self.visible() {
            return;
        }
        unwatch_outside(self.surface.hwnd());
        if !self.animations {
            self.hide_now();
            return;
        }
        self.closing = true;
        if self.style == PanelStyle::Launcher {
            // 160 ms to 0 opacity, .99 and 7 DIP lower.
            self.opacity.start(0.0, 0.16, 1.0, true);
            self.scale.start(0.99, 0.16, 1.0, true);
            self.shift.start(7.0, 0.16, 1.0, true);
        } else {
            if self.appear < 1.0 {
                // Closing during the opening: the glass is finished at once.
                self.appear = 1.0;
                self.surface.set_plate_opacity(1.0);
                self.surface.set_backdrop_opacity(1.0);
                self.dirty = true;
            }
            self.leave = 0.0;
            self.rise = -1.0;
        }
        self.last_frame.get_or_insert_with(Instant::now);
    }

    /// Gone at once, without the closing motion (another panel takes its place).
    pub fn hide_now(&mut self) {
        unwatch_outside(self.surface.hwnd());
        if self.surface.visible() {
            self.content.left();
        }
        if self.surface.visible() {
            self.hidden_at = Some(Instant::now());
        }
        self.closing = false;
        self.leave = -1.0;
        self.appear = 1.0;
        self.rise = -1.0;
        self.last_frame = None;
        self.surface.hide();
        self.surface.set_content_motion(1.0, 1.0, 0.5, 0.5, 0.0);
        self.surface.set_plate_opacity(1.0);
        self.surface.set_backdrop_opacity(1.0);
    }

    fn title(&self) -> String {
        let mut buf = [0u16; 80];
        // SAFETY: reads the window's title into a local buffer.
        let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(self.surface.hwnd(), &mut buf) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }

    pub fn window_rect(&self) -> RECT {
        let mut r = RECT::default();
        // SAFETY: reads the panel window's rectangle.
        let _ = unsafe { GetWindowRect(self.surface.hwnd(), &mut r) };
        r
    }

    /// Sizes and places the window (`Place`): above the dock band, 16 / 8 DIP in from the work area.
    fn place(&mut self, comp: &mut WinComp, device: &GraphicsDevice, dock: DockSide) -> WinResult<()> {
        self.surface.use_monitor_dpi(dock.monitor);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        // SAFETY: an initialised info block.
        let _ = unsafe { GetMonitorInfoW(dock.monitor, &mut info) };
        let s = self.surface.scale();
        let (m, w) = (info.rcMonitor, info.rcWork);
        let (sw, sh) = ((m.right - m.left) as f32 / s, (m.bottom - m.top) as f32 / s);
        let mut left = ((w.left - m.left) as f32 / s).max(0.0);
        let mut top = ((w.top - m.top) as f32 / s).max(0.0);
        let mut right = ((w.right - m.left) as f32 / s).min(sw);
        let mut bottom = ((w.bottom - m.top) as f32 / s).min(sh);
        // For a dock at the top everything is computed upside down (the work area's foot becomes the top).
        let mirrored = dock.edge == 1 && self.content.mirrors() && self.top_side == 0;
        if mirrored {
            top = (sh - bottom).max(0.0);
            bottom = sh;
        }
        match dock.edge {
            0 => left = left.max(dock.band),
            2 => right = right.min(sw - dock.band),
            _ => bottom = bottom.min(sh - dock.band),
        }
        let inset_x = 16.0f32.min(((right - left) / 8.0).max(0.0));
        let inset_y = 8.0f32.min(((bottom - top) / 8.0).max(0.0));
        let work = Rect::from_ltrb(left + inset_x, top + inset_y, right - inset_x, bottom - inset_y);
        let (pw, ph) = self.content.preferred();
        self.width = pw.min(work.width().max(1.0));
        self.height = ph.min(work.height().max(1.0));
        let placing = Placing { work, screen: (sw, sh), origin: (m.left, m.top), scale: s, band: dock.band, vertical: dock.edge == 0 || dock.edge == 2 };
        let mut at = self.content.position((self.width, self.height), &placing);
        let covers = self.content.covers_monitor();
        if covers {
            (self.width, self.height, at) = (sw, sh, Point::new(0.0, 0.0));
        }
        if mirrored {
            at.y = sh - at.y - self.height;
        }
        if !covers && (dock.edge == 0 || dock.edge == 2) && self.content.mirrors() && self.top_side == 0 {
            at = Point::new(if dock.edge == 0 { work.left } else { work.right - self.width }, at.y.clamp(work.top, (work.bottom - self.height).max(work.top)));
        }
        if self.top_side == 1 || self.top_side == 2 {
            at = Point::new(if self.top_side == 1 { 8.0 } else { (sw - self.width - 8.0).max(0.0) }, 30.0);
        }
        let px = |dip: f32| (dip * s + 0.5) as i32;
        self.screen = RECT { left: m.left + px(at.x), top: m.top + px(at.y), right: m.left + px(at.x) + px(self.width), bottom: m.top + px(at.y) + px(self.height) };
        self.surface.place(comp, self.screen.left, self.screen.top, px(self.width), px(self.height))?;
        self.surface.set_input_area(Rect::from_ltrb(0.0, 0.0, self.width, self.height));
        self.glass(comp, device, Rect::from_ltrb(0.0, 0.0, self.width, self.height))
    }

    /// The glass: its clip and its plate (tint and rim) in panel DIPs.
    fn glass(&mut self, comp: &mut WinComp, device: &GraphicsDevice, shape: Rect) -> WinResult<()> {
        let corner = CornerShape::g2(self.radius);
        if let Ok(path) = build_contour(shape, corner).to_d2d_geometry(device.d2d_factory())
            && let Ok(geometry) = path.cast::<ID2D1Geometry>()
        {
            let _ = self.surface.set_glass_outline(comp, device, &geometry);
        }
        let look = self.look;
        let (factory, generation) = (device.d2d_factory(), device.generation());
        let Self { surface, geom_cache, paint_cache, .. } = self;
        surface.draw_plate(comp, None, |ctx| {
            // SAFETY: the plate layer's context, scaled to DIPs.
            unsafe { ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0)))) };
            let mut dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
            // ponytail: a failed plate keeps the last one.
            let _ = draw_glass_plate(&mut dc, look, shape, corner, true);
        })
    }

    /// The motion's step; true while it moves.
    fn step(&mut self, seconds: f64, comp: &mut WinComp, device: &GraphicsDevice) -> bool {
        let (w, h) = (self.width, self.height);
        if self.style == PanelStyle::Launcher {
            self.opacity.step(seconds);
            self.scale.step(seconds);
            self.shift.step(seconds);
            self.surface.set_content_motion(self.opacity.value, self.scale.value, 0.5, 1.0, self.shift.value);
            return self.opacity.moving() || self.scale.moving() || self.shift.moving();
        }
        if self.leave >= 0.0 {
            // Smooth to .985, 12 DIP lower and transparent in 145 ms.
            self.leave = (self.leave + seconds / LEAVE_SECONDS).min(1.0);
            let k = spring_position(self.leave, 1.0) as f32;
            self.surface.set_content_motion(1.0 - k, 1.0 - 0.015 * k, 0.5, 1.0, 12.0 * k);
            return self.leave < 1.0;
        }
        if self.rise >= 0.0 {
            self.rise += seconds;
            // Scale and rise on SwiftEase (9.5) or a snappy spring over 340 ms, opacity over 135 ms.
            let t = (self.rise / 0.34).min(1.0);
            let k = if self.look.glass95() { swift_position(t) } else { spring_position(t, 0.86) } as f32;
            let shown = 0.12 + 0.88 * spring_position((self.rise / 0.135).min(1.0), 1.0) as f32;
            self.surface.set_content_motion(shown, 0.965 + 0.035 * k, 0.5, 1.0, 12.0 * (1.0 - k));
            // The rows are drawn into the content: drawn again while they arrive (the last of nine ends 524 ms in).
            if self.look.glass95() && seconds > 0.0 {
                self.dirty = true;
            }
            if self.rise < if self.look.glass95() { 0.53 } else { 0.34 } {
                return true;
            }
            self.rise = -1.0;
            self.surface.set_content_motion(1.0, 1.0, 0.5, 0.5, 0.0);
            self.dirty = true;
            return false;
        }
        if self.appear < 1.0 || seconds == 0.0 {
            self.appear = (self.appear + seconds / APPEAR_SECONDS).min(1.0);
            let t = self.appear;
            let k = spring_position(t, 0.88) as f32;
            // 3 % in at the sides, the top 8 % lower.
            let (ix, iy) = (w * 0.03 * (1.0 - k), h * 0.08 * (1.0 - k));
            let _ = self.glass(comp, device, Rect::from_ltrb(ix, iy, w - ix, h));
            let glass = smooth(0.0, 0.7, t) as f32;
            let arrive = smooth(0.05, 1.0, t) as f32;
            self.surface.set_plate_opacity(glass);
            self.surface.set_backdrop_opacity(glass);
            self.surface.set_content_motion(arrive, 0.975 + 0.025 * arrive, 0.5, 0.5, 0.0);
            return self.appear < 1.0;
        }
        false
    }

    /// Handles its messages, steps its motion and paints what changed. Call each loop turn.
    pub fn frame(&mut self, comp: &mut WinComp, device: &GraphicsDevice) {
        let events = std::mem::take(&mut *self.queue.borrow_mut());
        let (version, on) = (self.look.version, self.animations);
        let scale = self.surface.scale();
        for (message, w, l) in events {
            let at = Point::new((l & 0xFFFF) as i16 as f32 / scale, ((l >> 16) & 0xFFFF) as i16 as f32 / scale);
            match message {
                CLOSE => {
                    // A press outside: not on a place of the owner's (the key that opened it would open it again).
                    let pt = POINT { x: (l & 0xFFFF) as i16 as i32, y: ((l >> 16) & 0xFFFF) as i16 as i32 };
                    if !self.on_owned(pt) {
                        self.close();
                    }
                }
                windows::Win32::UI::WindowsAndMessaging::WM_CLOSE => self.close(),
                // Another window took the keyboard: a popup closes; an ordinary window (the settings) stays.
                WM_ACTIVATE if (w & 0xFFFF) as u32 == WA_INACTIVE && self.visible() && self.content.closes_outside() => {
                    let mut pt = POINT::default();
                    // SAFETY: plain cursor read.
                    let _ = unsafe { GetCursorPos(&mut pt) };
                    let r = self.window_rect();
                    let inside = pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom;
                    if !inside && !self.on_owned(pt) {
                        self.close();
                    }
                }
                WM_KEYDOWN if w == usize::from(VK_ESCAPE.0) => {
                    if !self.content.back() {
                        self.close();
                    }
                    self.dirty = true;
                }
                WM_KEYDOWN => {
                    if self.content.key(w as u16) {
                        self.dirty = true;
                    }
                }
                TEXT => {
                    self.content.text_changed();
                    self.dirty = true;
                }
                _ if self.closing => {}
                WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_CANCELMODE if (message != WM_MOUSEMOVE || self.direct || self.down.is_none()) && {
                    let used = self.content.pointer(message, at);
                    if message == WM_LBUTTONDOWN {
                        self.direct = used;
                    }
                    if message == WM_LBUTTONUP || message == WM_CANCELMODE {
                        std::mem::take(&mut self.direct) || used
                    } else {
                        used && self.direct
                    }
                } =>
                {
                    self.dirty = true;
                }
                WM_MOUSEWHEEL => {
                    let mut pt = POINT { x: (l & 0xFFFF) as i16 as i32, y: ((l >> 16) & 0xFFFF) as i16 as i32 };
                    // SAFETY: the wheel's point is on the screen; into the panel's window.
                    let _ = unsafe { windows::Win32::Graphics::Gdi::ScreenToClient(self.surface.hwnd(), &mut pt) };
                    if self.content.wheel(((w >> 16) & 0xFFFF) as u16 as i16, Point::new(pt.x as f32 / scale, pt.y as f32 / scale)) {
                        self.dirty = true;
                    }
                }
                WM_MOUSEMOVE | WM_MOUSELEAVE => {
                    let next = if message == WM_MOUSELEAVE { None } else { self.hit(at) };
                    if next != self.hover {
                        if let Some(id) = self.hover {
                            self.presses.entry(id).or_default().leave(version, on);
                        }
                        self.hover = next;
                        if let Some(id) = next {
                            self.presses.entry(id).or_default().enter(version, on);
                        }
                    }
                }
                WM_LBUTTONDOWN => {
                    self.down = self.hit(at);
                    if let Some(id) = self.down {
                        self.presses.entry(id).or_default().down(version, on);
                    }
                }
                WM_LBUTTONUP => {
                    let was = self.down.take();
                    let now_at = self.hit(at);
                    if let Some(id) = was {
                        self.presses.entry(id).or_default().up(now_at == Some(id), version, on);
                    }
                    if let Some(id) = was
                        && now_at == Some(id)
                    {
                        self.content.pressed(id);
                        self.dirty = true;
                        if self.content.wants_close() {
                            self.close();
                        }
                    }
                }
                WM_RBUTTONUP => {
                    if let Some(id) = self.hit(at) {
                        self.content.context(id);
                        self.dirty = true;
                    }
                }
                WM_CANCELMODE => {
                    if let Some(id) = self.down.take() {
                        self.presses.entry(id).or_default().up(false, version, on);
                    }
                }
                m if m != 0 && m == self.content.extra_message() => {
                    if self.content.extra(w, l) {
                        self.dirty = true;
                    }
                }
                _ => {}
            }
        }
        let now = Instant::now();
        self.release_idle(now, comp, device);
        if self.surface.visible() && !self.closing && self.content.poll() {
            self.dirty = true;
        }
        // The content's own motion began (a swipe let go): frames until it settles.
        if self.last_frame.is_none() && self.surface.visible() && !self.closing && self.content.step(0.0) {
            self.last_frame = Some(now);
        }
        if self.content.due().is_some_and(|due| now >= due) {
            self.time_changed();
        }
        if let Some(last) = self.last_frame {
            let dt = now.duration_since(last).as_secs_f64();
            let mut moving = self.step(dt, comp, device);
            if self.surface.visible() && !self.closing && self.content.step(dt) {
                self.dirty = true;
                moving = true;
            }
            let mut pressing = false;
            for press in self.presses.values_mut() {
                press.step(dt);
                pressing |= press.moving();
            }
            self.presses.retain(|_, p| !p.at_rest());
            self.dirty |= pressing;
            moving |= pressing;
            if !moving && self.closing {
                self.hide_now();
                return;
            }
            self.last_frame = moving.then_some(now);
        }
        if std::mem::take(&mut self.dirty) && self.surface.visible() {
            let _ = self.paint(comp, device);
        }
        if let Some((items, at)) = self.content.take_menu() {
            // After the panel is drawn: blocks in the menu's own loop until a choice or a press elsewhere, the panel open
            // under it. ponytail: while it shows the owner's loop waits (the dock's clock, the island, the shell
            // notices catch up when it goes), as C++'s modal menus; a frame callback inside the menu's loop if that
            // ever shows.
            let look = self.look;
            let host = self.menu.get_or_insert_with(|| otb_widgets::glass_menu_host::GlassMenuHost::new(device, look));
            let chosen = host.run(comp, device, items, at);
            self.content.menu_chosen(chosen);
            self.dirty = true;
        }
        if !self.presses.is_empty() && self.last_frame.is_none() && self.presses.values().any(ButtonPress::moving) {
            self.last_frame = Some(now);
        }
    }

    fn hit(&self, at: Point) -> Option<i32> {
        self.spots.iter().rev().find(|(r, _)| at.x >= r.left && at.x < r.right && at.y >= r.top && at.y < r.bottom).map(|(_, id)| *id)
    }

    fn paint(&mut self, comp: &mut WinComp, device: &GraphicsDevice) -> WinResult<()> {
        let (factory, generation, write) = (device.d2d_factory(), device.generation(), device.write_factory());
        let look = self.look;
        let (width, height) = (self.width, self.height);
        let rise = if self.look.glass95() { self.rise } else { -1.0 };
        let Self { surface, content, geom_cache, paint_cache, glyphs, formats, spots, presses, .. } = self;
        let formats = formats.get_or_insert_with(|| TextFormatCache::new(write));
        spots.clear();
        surface.draw(comp, |ctx| {
            // SAFETY: valid device context scaled to DIPs by `Surface::draw`.
            unsafe { ctx.Clear(Some(&to_d2d_color(Color::from_rgba8(0, 0, 0, 0)))) };
            let dc = DrawCtx { ctx, factory, geom_cache, paint_cache, generation };
            let mut p = Painter { dc, look, width, height, write, formats, glyphs, spots, presses, rise, inert: false };
            // ponytail: a failed draw keeps the last picture; the next change paints again.
            let _ = content.content(&mut p);
        })?;
        self.painted += 1;
        Ok(())
    }
}

impl<C: PanelContent> Drop for Panel<C> {
    fn drop(&mut self) {
        unwatch_outside(self.surface.hwnd());
    }
}

/// Smoothstep of `t` between `a` and `b`.
fn smooth(a: f64, b: f64, t: f64) -> f64 {
    let x = ((t - a) / (b - a)).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Drawing the content: words, glyphs, cards and buttons that react to the pointer.
pub struct Painter<'a, 'b> {
    pub dc: DrawCtx<'a>,
    pub look: ThemeStyle,
    pub width: f32,
    pub height: f32,
    write: &'b IDWriteFactory,
    formats: &'b mut TextFormatCache,
    glyphs: &'b mut GlyphPathCache,
    spots: &'b mut Vec<(Rect, i32)>,
    presses: &'b HashMap<i32, ButtonPress>,
    rise: f64,
    /// While set, [`Painter::press`] only draws (a widget's body in edit mode takes no clicks).
    pub inert: bool,
}

impl<'a, 'b> Painter<'a, 'b> {
    /// The drawing pieces, for painters of their own (the widget gallery's live tiles).
    pub fn parts(&mut self) -> (&mut DrawCtx<'a>, &'b IDWriteFactory, &mut TextFormatCache, &mut GlyphPathCache) {
        (&mut self.dc, self.write, &mut *self.formats, &mut *self.glyphs)
    }

    /// A painter for a window of its own (the Now Bar), with no press motion of its own.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        dc: DrawCtx<'a>,
        look: ThemeStyle,
        size: (f32, f32),
        write: &'b IDWriteFactory,
        formats: &'b mut TextFormatCache,
        glyphs: &'b mut GlyphPathCache,
        spots: &'b mut Vec<(Rect, i32)>,
        presses: &'b HashMap<i32, ButtonPress>,
    ) -> Self {
        Self { dc, look, width: size.0, height: size.1, write, formats, glyphs, spots, presses, rise: -1.0, inert: false }
    }
}

impl Painter<'_, '_> {
    pub fn ink(&self) -> Color {
        otb_theme::text_color(self.look, 1.0)
    }

    pub fn muted(&self) -> Color {
        otb_theme::muted_color(self.look, 1.0)
    }

    /// One line of words (`draw::Label`).
    pub fn label(&mut self, text: &str, size: f32, weight: u32, align: TextAlign, rect: Rect, color: Color) -> WinResult<()> {
        let format = self.formats.ui(self.write, size, weight, align)?;
        draw_text(self.dc.ctx, self.dc.paint_cache, self.dc.generation, text, &format, rect, color)
    }

    /// A line glyph (24-unit SVG path, 1.8 stroke) centred at `at`.
    pub fn glyph(&mut self, svg: &'static str, at: Point, size: f32, color: Color) -> WinResult<()> {
        let geometry: ID2D1Geometry = self.glyphs.get_or_build_for(self.dc.factory, self.dc.generation, svg)?.cast()?;
        let brush = self.dc.paint_cache.brush(self.dc.ctx, self.dc.generation, color)?;
        let k = size / 24.0;
        let local = Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: at.x - size / 2.0, M32: at.y - size / 2.0 };
        // SAFETY: draws on the live context; the transform is restored.
        unsafe {
            let mut before = Matrix3x2::identity();
            self.dc.ctx.GetTransform(&mut before);
            self.dc.ctx.SetTransform(&(local * before));
            self.dc.ctx.DrawGeometry(&geometry, &brush, 1.8, None);
            self.dc.ctx.SetTransform(&before);
        }
        Ok(())
    }

    /// One of the named glyphs (`glyphs::Draw`).
    pub fn named(&mut self, kind: &str, at: Point, size: f32, color: Color, wifi: Option<otb_theme::WifiMark>) -> WinResult<()> {
        otb_theme::draw_named_glyph(&mut self.dc, self.glyphs, kind, color, at, size, wifi).map(|_| ())
    }

    fn layout(&mut self, text: &str, size: f32, weight: u32, width: f32) -> WinResult<windows::Win32::Graphics::DirectWrite::IDWriteTextLayout> {
        let format = self.formats.ui(self.write, size, weight, TextAlign::Leading)?;
        let wide: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: a DirectWrite layout over a local buffer.
        unsafe {
            let layout = self.write.CreateTextLayout(&wide, &format, width.max(1.0), 10_000.0)?;
            layout.SetWordWrapping(windows::Win32::Graphics::DirectWrite::DWRITE_WORD_WRAPPING_WRAP)?;
            layout.SetParagraphAlignment(windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            Ok(layout)
        }
    }

    /// The height of words wrapped at `width` (`TextHeight`).
    pub fn text_height(&mut self, text: &str, size: f32, weight: u32, width: f32) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let Ok(layout) = self.layout(text, size, weight, width) else { return 0.0 };
        let mut metrics = windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS::default();
        // SAFETY: reads the layout's metrics into a local.
        let _ = unsafe { layout.GetMetrics(&mut metrics) };
        metrics.height.ceil()
    }

    /// Words wrapped in `rect`, from its top, cut at its bottom (`Label` with wrapping).
    pub fn paragraph(&mut self, text: &str, size: f32, weight: u32, align: TextAlign, rect: Rect, color: Color) -> WinResult<()> {
        if text.is_empty() {
            return Ok(());
        }
        let layout = self.layout(text, size, weight, rect.width())?;
        let brush = self.dc.paint_cache.brush(self.dc.ctx, self.dc.generation, color)?;
        // SAFETY: draws the layout clipped to its box on the live context.
        unsafe {
            layout.SetTextAlignment(match align {
                TextAlign::Leading => windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_LEADING,
                TextAlign::Center => windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_CENTER,
                TextAlign::Trailing => windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            self.dc.ctx.PushAxisAlignedClip(&D2D_RECT_F { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.dc.ctx.DrawTextLayout(windows_numerics::Vector2 { X: rect.left, Y: rect.top }, &layout, &brush, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE);
            self.dc.ctx.PopAxisAlignedClip();
        }
        Ok(())
    }

    /// The width of one line of words.
    pub fn text_width(&mut self, text: &str, size: f32, weight: u32) -> f32 {
        self.formats.ui(self.write, size, weight, TextAlign::Leading).map_or(0.0, |f| otb_widgets::text::measure_text_width(self.write, &f, text))
    }

    /// A filled rounded rectangle in one colour.
    pub fn fill(&mut self, rect: Rect, corner: f32, color: Color) -> WinResult<()> {
        let shape = if corner * 2.0 >= rect.width().min(rect.height()) - 0.01 { CornerShape::Pill } else { CornerShape::g2(corner) };
        fill_shape(&mut self.dc, rect, shape, color)
    }

    /// The battery pill (`DrawBatteryPill`).
    pub fn battery(&mut self, rect: Rect, level: Option<i32>, connected: bool) -> WinResult<()> {
        otb_widgets::battery_pill::draw_battery_pill(&mut self.dc, self.write, self.formats, rect, level, connected, !self.look.day, None, None)
    }

    /// The glass slider's track and fill (`DrawGlassSlider`, without its mark).
    pub fn slider(&mut self, rect: Rect, value: i32, vertical: bool) -> WinResult<()> {
        otb_widgets::pill_slider::draw_glass_slider(&mut self.dc, self.look, rect, value, true, vertical)
    }

    /// Drawing inside `view` only; the buttons registered meanwhile are cut to it (`ScrollView`, `ClipSpots`).
    pub fn clipped(&mut self, view: Rect, body: impl FnOnce(&mut Self) -> WinResult<()>) -> WinResult<()> {
        let from = self.spots.len();
        // SAFETY: the clip is popped below on the same context.
        unsafe { self.dc.ctx.PushAxisAlignedClip(&D2D_RECT_F { left: view.left, top: view.top, right: view.right, bottom: view.bottom }, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
        let out = body(self);
        // SAFETY: pops the clip pushed above.
        unsafe { self.dc.ctx.PopAxisAlignedClip() };
        for (r, _) in &mut self.spots[from..] {
            *r = Rect::from_ltrb(r.left.max(view.left), r.top.max(view.top), r.right.min(view.right), r.bottom.min(view.bottom));
        }
        out
    }

    /// A scrolled view (`view`) whose edges fade over 16 DIPs where more lies beyond them (`more`: above, below)
    /// instead of a hard cut through what scrolled past; otherwise [`Painter::clipped`].
    pub fn scrolled(&mut self, view: Rect, more: (bool, bool), body: impl FnOnce(&mut Self) -> WinResult<()>) -> WinResult<()> {
        if !more.0 && !more.1 {
            return self.clipped(view, body);
        }
        const FADE: f32 = 16.0;
        let h = view.height().max(1.0);
        let edge = (FADE / h).min(0.5);
        let (clear, solid) = (Color::new(0.0, 0.0, 0.0, 0.0), Color::new(0.0, 0.0, 0.0, 1.0));
        let stops = [(0.0, if more.0 { clear } else { solid }), (edge, solid), (1.0 - edge, solid), (1.0, if more.1 { clear } else { solid })];
        let mask = otb_theme::linear_gradient(&mut self.dc, &stops, (0.0, view.top), (0.0, view.bottom), 1.0)?;
        let params = D2D1_LAYER_PARAMETERS1 {
            contentBounds: D2D_RECT_F { left: view.left, top: view.top, right: view.right, bottom: view.bottom },
            geometricMask: std::mem::ManuallyDrop::new(None),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(),
            opacity: 1.0,
            opacityBrush: std::mem::ManuallyDrop::new(Some(windows::core::Interface::cast(&mask)?)),
            layerOptions: D2D1_LAYER_OPTIONS1_NONE,
        };
        // SAFETY: the layer is popped below on the same context.
        unsafe { self.dc.ctx.PushLayer(&params, None) };
        drop(std::mem::ManuallyDrop::into_inner(params.opacityBrush));
        let out = self.clipped(view, body);
        // SAFETY: pops the layer pushed above.
        unsafe { self.dc.ctx.PopLayer() };
        out
    }

    /// [`Painter::clipped`] cut to a G2 rounded `view` of `radius` (a list in a rounded card): rows scrolled past it
    /// follow the card's corners instead of a square edge.
    pub fn clipped_g2(&mut self, view: Rect, radius: f32, body: impl FnOnce(&mut Self) -> WinResult<()>) -> WinResult<()> {
        let shape = build_contour(view, CornerShape::g2(radius)).to_d2d_geometry(self.dc.factory)?;
        let params = D2D1_LAYER_PARAMETERS1 {
            contentBounds: D2D_RECT_F { left: view.left, top: view.top, right: view.right, bottom: view.bottom },
            geometricMask: std::mem::ManuallyDrop::new(Some(windows::core::Interface::cast(&shape)?)),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(),
            opacity: 1.0,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS1_NONE,
        };
        // SAFETY: the layer is popped below on the same context.
        unsafe { self.dc.ctx.PushLayer(&params, None) };
        drop(std::mem::ManuallyDrop::into_inner(params.geometricMask));
        let from = self.spots.len();
        let out = body(self);
        // SAFETY: pops the layer pushed above.
        unsafe { self.dc.ctx.PopLayer() };
        for (r, _) in &mut self.spots[from..] {
            *r = Rect::from_ltrb(r.left.max(view.left), r.top.max(view.top), r.right.min(view.right), r.bottom.min(view.bottom));
        }
        out
    }

    /// Shifted by (`dx`, `dy`) at `opacity` (a card being swiped away).
    pub fn moved(&mut self, dx: f32, dy: f32, opacity: f32, body: impl FnOnce(&mut Self) -> WinResult<()>) -> WinResult<()> {
        self.layer(Matrix3x2::translation(dx, dy), opacity, body)
    }

    /// At `opacity` (an unavailable toggle, the dimmed edit body).
    /// `body` drawn in its own units, scaled by `k` from (`dx`, `dy`), at `opacity` (the full-screen player).
    pub fn zoomed(&mut self, dx: f32, dy: f32, k: f32, opacity: f32, body: impl FnOnce(&mut Self) -> WinResult<()>) -> WinResult<()> {
        self.layer(Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: dx, M32: dy }, opacity, body)
    }

    pub fn faded(&mut self, opacity: f32, body: impl FnOnce(&mut Self) -> WinResult<()>) -> WinResult<()> {
        if opacity >= 1.0 {
            return body(self);
        }
        self.layer(Matrix3x2::identity(), opacity, body)
    }

    /// Device pixels per DIP (the drawing's own scale).
    pub fn scale(&self) -> f32 {
        let mut m = Matrix3x2::identity();
        // SAFETY: reads the live context's transform.
        unsafe { self.dc.ctx.GetTransform(&mut m) };
        m.M11.abs().max(0.01)
    }

    /// A text field's words, placeholder, composition and caret in `rect`.
    pub fn text_field(&mut self, field: &mut otb_widgets::TextField, rect: Rect, size: f32, ink: Color, placeholder: &str, placeholder_ink: Color) -> WinResult<()> {
        field.draw(self.dc.ctx, self.write, self.formats, self.dc.paint_cache, self.dc.generation, rect, size, ink, placeholder, placeholder_ink, now_ms())
    }

    /// A picture filling `rect`.
    pub fn bitmap(&mut self, bitmap: &windows::Win32::Graphics::Direct2D::ID2D1Bitmap, rect: Rect) {
        // SAFETY: draws on the live context.
        unsafe {
            self.dc.ctx.DrawBitmap(
                bitmap,
                Some(&D2D_RECT_F { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }),
                1.0,
                windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                None,
                None,
            )
        };
    }

    /// A picture filling `rect` cut to a G2 shape of `corner` (`draw::Cover`): the source cropped to the rect's shape.
    pub fn cover(&mut self, bitmap: &windows::Win32::Graphics::Direct2D::ID2D1Bitmap, rect: Rect, corner: f32) -> WinResult<()> {
        let shape = build_contour(rect, CornerShape::g2(corner)).to_d2d_geometry(self.dc.factory)?;
        // SAFETY: the picture cut to the shape on the live context; the layer is popped below.
        unsafe {
            let size = bitmap.GetSize();
            let k = (size.width / rect.width()).min(size.height / rect.height());
            let (sw, sh) = (rect.width() * k, rect.height() * k);
            let source = D2D_RECT_F { left: (size.width - sw) / 2.0, top: (size.height - sh) / 2.0, right: (size.width + sw) / 2.0, bottom: (size.height + sh) / 2.0 };
            let params = D2D1_LAYER_PARAMETERS1 {
                contentBounds: D2D_RECT_F { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom },
                geometricMask: std::mem::ManuallyDrop::new(Some(shape.cast()?)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.dc.ctx.PushLayer(&params, None);
            self.dc.ctx.DrawBitmap(
                bitmap,
                Some(&D2D_RECT_F { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }),
                1.0,
                windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC,
                Some(&source),
                None,
            );
            self.dc.ctx.PopLayer();
            drop(std::mem::ManuallyDrop::into_inner(params.geometricMask));
        }
        Ok(())
    }

    /// The film face (`material::Film`): a row's quieter plate.
    pub fn film(&mut self, rect: Rect, corner: f32) -> WinResult<()> {
        otb_theme::material::draw_film(&mut self.dc, self.look, rect, CornerShape::g2(corner), 1.0)
    }

    /// `body` turned by `degrees` around `centre`.
    pub fn turned(&mut self, degrees: f32, centre: Point, body: impl FnOnce(&mut Self) -> WinResult<()>) -> WinResult<()> {
        self.layer(Matrix3x2::rotation_around(degrees, windows_numerics::Vector2 { X: centre.x, Y: centre.y }), 1.0, body)
    }

    /// The card face (`material::Card`).
    pub fn card(&mut self, rect: Rect, corner: f32) -> WinResult<()> {
        draw_card(&mut self.dc, self.look, rect, CornerShape::g2(corner), 1.0)
    }

    pub fn circle(&mut self, centre: Point, r: f32, color: Color) -> WinResult<()> {
        fill_shape(&mut self.dc, Rect::from_ltrb(centre.x - r, centre.y - r, centre.x + r, centre.y + r), CornerShape::Circle, color)
    }

    /// A button: registered for hit testing and drawn with its press scale and opacity.
    pub fn press(&mut self, id: i32, rect: Rect, body: impl FnOnce(&mut Self) -> WinResult<()>) -> WinResult<()> {
        if self.inert {
            return body(self);
        }
        self.spots.push((rect, id));
        let Some(press) = self.presses.get(&id).copied().filter(|p| !p.at_rest()) else {
            return body(self);
        };
        let s = press.scale.value;
        let centre = Point::new((rect.left + rect.right) / 2.0, (rect.top + rect.bottom) / 2.0);
        let local = Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: centre.x * (1.0 - s), M32: centre.y * (1.0 - s) };
        self.layer(local, press.opacity.value, body)
    }

    /// A place that takes presses without a button's motion (a box whose presses stay inside it).
    pub fn spot(&mut self, id: i32, rect: Rect) {
        self.spots.push((rect, id));
    }

    /// A path's stroke in one colour with its origin at `at` (`QuickResizeGrip`).
    pub fn curve(&mut self, svg: &'static str, at: Point, width: f32, color: Color) -> WinResult<()> {
        let geometry: ID2D1Geometry = self.glyphs.get_or_build_for(self.dc.factory, self.dc.generation, svg)?.cast()?;
        let brush = self.dc.paint_cache.brush(self.dc.ctx, self.dc.generation, color)?;
        let mut before = Matrix3x2::identity();
        // SAFETY: draws on the live context; the transform is restored.
        unsafe {
            self.dc.ctx.GetTransform(&mut before);
            self.dc.ctx.SetTransform(&(Matrix3x2::translation(at.x, at.y) * before));
            self.dc.ctx.DrawGeometry(&geometry, &brush, width, None);
            self.dc.ctx.SetTransform(&before);
        }
        Ok(())
    }

    /// The outline of a rounded rectangle.
    pub fn outline(&mut self, rect: Rect, corner: f32, width: f32, color: Color) -> WinResult<()> {
        otb_theme::stroke_shape(&mut self.dc, rect, CornerShape::g2(corner.max(0.0)), color, width)
    }

    /// A top-level row of the content (`Motion.Reveal`): while a Rise opening reveals them, row `index` waits
    /// 70 + 28 * index ms, then fades in rising 9 DIP over 230 ms.
    pub fn reveal_row(&mut self, index: usize, body: impl FnOnce(&mut Self) -> WinResult<()>) -> WinResult<()> {
        if self.rise < 0.0 {
            return body(self);
        }
        let k = swift_position(((self.rise - 0.07 - 0.028 * index.min(8) as f64) / 0.23).clamp(0.0, 1.0)) as f32;
        self.layer(Matrix3x2::translation(0.0, 9.0 * (1.0 - k)), k, body)
    }

    fn layer(&mut self, local: Matrix3x2, opacity: f32, body: impl FnOnce(&mut Self) -> WinResult<()>) -> WinResult<()> {
        let params = D2D1_LAYER_PARAMETERS1 {
            contentBounds: D2D_RECT_F { left: f32::MIN, top: f32::MIN, right: f32::MAX, bottom: f32::MAX },
            geometricMask: std::mem::ManuallyDrop::new(None),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(),
            opacity,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS1_NONE,
        };
        let mut before = Matrix3x2::identity();
        // SAFETY: the layer and transform are undone below on the same context.
        unsafe {
            self.dc.ctx.GetTransform(&mut before);
            self.dc.ctx.SetTransform(&(local * before));
            self.dc.ctx.PushLayer(&params, None);
        }
        let out = body(self);
        // SAFETY: pops the layer pushed above and restores the transform.
        unsafe {
            self.dc.ctx.PopLayer();
            self.dc.ctx.SetTransform(&before);
        }
        out
    }
}

/// `content` drawn off screen at `scale` into a PNG (the 1x / 2x captures, `otb-qa captures`): its plate (the glass
/// tint and rim, without the live backdrop blur only composition has) under what it draws, `radius` its corners. It is
/// loaded first, as a panel does when it opens.
pub fn render_offscreen<C: PanelContent>(device: &GraphicsDevice, content: &mut C, look: ThemeStyle, radius: f32, scale: f32, path: &std::path::Path) -> WinResult<()> {
    content.load();
    let (w, h) = content.preferred();
    let (factory, generation, write) = (device.d2d_factory(), device.generation(), device.write_factory());
    let (mut geom_cache, mut paint_cache) = (GeometryCache::new(64), PaintCache::new(16, 8));
    let (mut formats, mut glyphs) = (TextFormatCache::new(write), GlyphPathCache::new(64));
    let (mut spots, presses) = (Vec::new(), HashMap::new());
    let mut result = Ok(());
    otb_gfx::render_offscreen_to_png(device, w.ceil() as u32, h.ceil() as u32, scale, path, |ctx| {
        let mut dc = DrawCtx { ctx, factory, geom_cache: &mut geom_cache, paint_cache: &mut paint_cache, generation };
        let shape = Rect::from_ltrb(0.0, 0.0, w, h);
        let _ = draw_glass_plate(&mut dc, look, shape, CornerShape::g2(radius), true);
        let mut p = Painter::new(dc, look, (w, h), write, &mut formats, &mut glyphs, &mut spots, &presses);
        result = content.content(&mut p);
    })?;
    result
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placing_turns_screen_pixels_into_monitor_dips() {
        let at = Placing { work: Rect::from_ltrb(0.0, 0.0, 100.0, 100.0), screen: (1440.0, 960.0), origin: (-2880, 0), scale: 2.0, band: 68.0, vertical: false };
        let r = at.dips(RECT { left: -2880 + 200, top: 100, right: -2880 + 400, bottom: 300 });
        assert_eq!((r.left, r.top, r.right, r.bottom), (100.0, 50.0, 200.0, 150.0));
        assert!((smooth(0.0, 0.7, 0.35) - 0.5).abs() < 1e-9);
        assert_eq!(smooth(0.05, 1.0, 0.0), 0.0);
    }
}

//! The volume and brightness bar (`native/src/launcher/Hud.cpp`, C# HudWindow with ShellController.ShowHud /
//! ReplaceNativeOsd): at the bottom middle of the pointer's monitor, 286 x 60, shown for 1.5 s, in place of Windows'
//! own bar in replace mode. A volume change shows it (not while quick settings shows it with its own sliders, not
//! while the island shows volume itself, and not for the level a newly chosen output brings); brightness only when a
//! brightness key brought up Windows' bar (`replace`), with the level Windows reports (no display query).
//!
//! ponytail: without a reported panel level (an external monitor) Windows' bar stays (C++ asked the monitor then); the
//! classic slider before UI 9.0, the output's own glyph and name on the bar, and the Fluid arrival are not drawn.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use otb_core::{Point, Rect};
use otb_gfx::{GraphicsDevice, WinComp};
use otb_system::audio::{AudioCommand, AudioState};
use otb_winrt::service::Subscription;
use windows::Win32::Foundation::HWND;
use windows::core::Result as WinResult;

use crate::panel::{DockSide, Painter, Panel, PanelContent, PanelStyle, Placing};

const WIDTH: f32 = 286.0;
const HEIGHT: f32 = 60.0;
const SHOWN_FOR: Duration = Duration::from_millis(1500);
/// No level yet.
const UNKNOWN: u32 = u32::MAX;

type AudioSub = Subscription<AudioState, AudioCommand, otb_system::audio::AudioWorkerDriver<otb_system::Win32AudioBackend>>;

/// The bar's content: what it shows and until when.
pub struct HudBar {
    brightness: bool,
    value: i32,
    muted: bool,
    until: Instant,
    close: bool,
}

impl PanelContent for HudBar {
    fn activates(&self) -> bool {
        false
    }

    fn closes_outside(&self) -> bool {
        false
    }

    fn preferred(&self) -> (f32, f32) {
        (WIDTH, HEIGHT)
    }

    /// The bottom middle of the monitor, above the dock.
    fn position(&self, (w, h): (f32, f32), at: &Placing) -> Point {
        Point::new((at.screen.0 - w) / 2.0, at.work.bottom - 16.0 - h)
    }

    /// From 9.0 the slider is the whole bar, its glyph at the start.
    fn content(&mut self, p: &mut Painter<'_, '_>) -> WinResult<()> {
        let shown = if self.muted { 0 } else { self.value };
        let whole = Rect::from_ltrb(0.0, 0.0, p.width, p.height);
        p.slider(whole, shown, false)?;
        let glyph = match (self.brightness, self.muted || self.value <= 0, self.value <= 33) {
            (true, ..) => "brightness",
            (false, true, _) => "mute",
            (false, false, true) => "volume-low",
            _ => "volume",
        };
        let ink = if shown > 12 { otb_theme::on_ink_color(p.look, 1.0) } else { p.ink() };
        p.named(glyph, Point::new(30.0, p.height / 2.0), 22.0, ink, None)
    }

    fn pressed(&mut self, _id: i32) {}

    fn wants_close(&mut self) -> bool {
        std::mem::take(&mut self.close)
    }

    fn due(&self) -> Option<Instant> {
        Some(self.until)
    }

    fn time_changed(&mut self) -> bool {
        if Instant::now() >= self.until {
            self.close = true;
        }
        false
    }
}

/// What the bar asks of its owner each frame: whether quick settings is open (its sliders show the change) and the
/// island (it shows volume itself, and takes brightness while it can).
pub struct HudWorld<'a> {
    pub busy: bool,
    /// The island is on (it shows volume itself).
    pub island: bool,
    /// Gives the island a brightness level; false while it cannot take it.
    pub island_light: &'a mut dyn FnMut(i32) -> bool,
}

/// The bar and what it watches: the volume (always, through the shared audio service) and the reported brightness.
pub struct Hud {
    panel: Option<Panel<HudBar>>,
    audio_sub: Option<AudioSub>,
    volume: Option<(u8, bool)>,
    device: String,
    switched_at: Option<Instant>,
    /// The panel brightness Windows reported last (`UNKNOWN` before the first), and when.
    reported: Arc<AtomicU32>,
    seen: u32,
    reported_at: Option<Instant>,
    /// A brightness key brought Windows' bar up (`replace`) and its level has not come yet.
    asked: Option<Instant>,
    _brightness: otb_system::power_mode::BrightnessWatch,
    shown_volume_at: Option<Instant>,
    showing_volume: bool,
    island_light_at: Option<Instant>,
}

impl Hud {
    /// Watches with `audio` (the shared service); `wake` asks the owner's loop to come round (a level reported on
    /// Windows' thread).
    pub fn new(audio: Option<&otb_system::AudioService>, wake: otb_winrt::Waker) -> Self {
        let reported = Arc::new(AtomicU32::new(UNKNOWN));
        let sink = Arc::clone(&reported);
        let audio_sub = audio.map(|a| a.subscribe_with_wake(Arc::clone(&wake)));
        let brightness = otb_system::power_mode::watch_brightness(move |level| {
            sink.store(level.min(100), Ordering::Release);
            wake();
        });
        Self {
            panel: None,
            audio_sub,
            volume: None,
            device: String::new(),
            switched_at: None,
            reported,
            seen: UNKNOWN,
            reported_at: None,
            asked: None,
            _brightness: brightness,
            shown_volume_at: None,
            showing_volume: false,
            island_light_at: None,
        }
    }

    fn visible(&self) -> bool {
        self.panel.as_ref().is_some_and(|p| p.visible())
    }

    /// Windows' own bar is about to show (\`Replace\`): true when this one shows instead.
    pub fn replace(&mut self, world: &mut HudWorld<'_>) -> Option<(bool, i32, bool)> {
        let now = Instant::now();
        // A volume key that changed nothing (already at an end), or whose change was shown before Windows' bar came.
        let key = otb_shell::start_key_hook::volume_key_at();
        let tick = crate::panel::now_ms();
        if let Some((value, muted)) = self.volume
            && key != 0
            && tick.saturating_sub(key) < 700
        {
            return (!world.busy && !world.island).then_some((false, i32::from(value), muted)).or(Some((false, -1, false)));
        }
        if self.visible() && self.showing_volume && self.shown_volume_at.is_some_and(|t| t.elapsed() < Duration::from_millis(350)) {
            return Some((false, -1, false));
        }
        // A brightness key: the level Windows has just reported, or wait for it; without any level Windows' bar stays.
        self.asked = Some(now);
        if self.reported_at.is_some_and(|t| now.duration_since(t) < Duration::from_millis(500)) && self.seen != UNKNOWN {
            return (!world.busy).then_some((true, self.seen as i32, false)).or(Some((true, -1, false)));
        }
        if self.seen == UNKNOWN {
            self.asked = None;
            return None;
        }
        Some((true, -1, false))
    }

    /// Shows the bar (or gives brightness to the island).
    /// `level`: (brightness, value, muted), as [`Hud::replace`] gives it; a negative value shows nothing.
    pub fn show(&mut self, comp: &mut WinComp, device: &GraphicsDevice, side: DockSide, world: &mut HudWorld<'_>, (brightness, value, muted): (bool, i32, bool)) {
        if value < 0 {
            return;
        }
        if brightness && world.island && (world.island_light)(value) {
            self.island_light_at = Some(Instant::now());
            return;
        }
        if self.panel.is_none() {
            let bar = HudBar { brightness, value, muted, until: Instant::now(), close: false };
            self.panel = Panel::new(comp, "One TaskBar \u{b7} 밝기 및 음량", HEIGHT / 2.0, PanelStyle::Appear, bar).inspect_err(|e| tracing::warn!(%e, "volume bar")).ok();
        }
        let Some(panel) = &mut self.panel else { return };
        (panel.content.brightness, panel.content.value, panel.content.muted) = (brightness, value, muted);
        panel.content.until = Instant::now() + SHOWN_FOR;
        self.showing_volume = !brightness;
        if !brightness {
            self.shown_volume_at = Some(Instant::now());
        }
        let result = if panel.visible() {
            panel.repaint();
            Ok(())
        } else {
            panel.open(comp, device, side)
        };
        if let Err(e) = result {
            tracing::warn!(%e, "volume bar not shown");
        }
    }

    /// The volume and brightness news since the last frame, then the bar's own frame.
    pub fn frame(&mut self, comp: &mut WinComp, device: &GraphicsDevice, side: DockSide, world: &mut HudWorld<'_>) -> bool {
        if let Some(state) = self.audio_sub.as_ref().and_then(|s| s.receiver().try_iter().last())
            && state.available
        {
            let now = (state.volume, state.muted);
            if state.device_name != self.device {
                // Switching the output (earbuds connecting) brings that device's own level: not the owner's doing.
                if !self.device.is_empty() {
                    self.switched_at = Some(Instant::now());
                }
                self.device = state.device_name.clone();
            }
            let changed = self.volume.is_some_and(|v| v != now);
            self.volume = Some(now);
            let switching = self.switched_at.is_some_and(|t| t.elapsed() < Duration::from_millis(2500));
            if changed && !switching && !world.busy && !world.island {
                self.show(comp, device, side, world, (false, i32::from(now.0), now.1));
            }
        }
        let level = self.reported.load(Ordering::Acquire);
        if level != UNKNOWN && level != self.seen {
            let first = self.seen == UNKNOWN;
            self.seen = level;
            let at = Instant::now();
            self.reported_at = Some(at);
            // Only a change a key asked for: Windows has just brought up its bar, or ours is still up showing brightness
            // (a held key does not bring Windows' bar up again). Adaptive brightness changes the level without either.
            let showing = (self.visible() && !self.showing_volume) || self.island_light_at.is_some_and(|t| at.duration_since(t) < Duration::from_millis(1600));
            let wanted = self.asked.is_some_and(|t| at.duration_since(t) < Duration::from_millis(1200));
            if !first && (showing || wanted) && !world.busy {
                self.asked = None;
                self.show(comp, device, side, world, (true, level as i32, false));
            }
        }
        let Some(panel) = &mut self.panel else { return false };
        panel.frame(comp, device);
        panel.animating()
    }

    pub fn next_wake(&self) -> Option<Duration> {
        self.panel.as_ref().and_then(|p| p.next_wake())
    }

    pub fn hwnd(&self) -> Option<HWND> {
        self.panel.as_ref().map(|p| p.hwnd())
    }
}

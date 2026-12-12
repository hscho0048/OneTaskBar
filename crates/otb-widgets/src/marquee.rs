//! Overflowing title marquee with cached animation/power status (`native/src/ui/Marquee.h`, `Marquee.cpp`).
//!
//! Fixes `Marquee.cpp:23-26` by caching `SPI_GETCLIENTAREAANIMATION` and `GetSystemPowerStatus` across
//! ticks (`SYSTEM_STATUS_TTL_MS = 2_000`) instead of issuing two kernel/user32 calls every 33ms frame.

use otb_core::{Color, Rect};
use otb_gfx::{ClipGuard, DeviceGeneration};
use otb_theme::PaintCache;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::{D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, ID2D1DeviceContext};
use windows::Win32::Graphics::DirectWrite::IDWriteFactory;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW};
use windows::core::Result as WinResult;
use windows_core::BOOL;

use crate::text::{TextAlign, TextFormatCache, draw_text, measure_text_width};

const SYSTEM_STATUS_TTL_MS: u64 = 2_000;
const REST_SECONDS: f64 = 1.2;
const SPEED_DIP_PER_SEC: f64 = 25.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarqueeEnvironment {
    pub animations_enabled: bool,
    pub on_battery: bool,
}

impl MarqueeEnvironment {
    pub fn query_system() -> Self {
        let mut anim = BOOL(1);
        // SAFETY: `SPI_GETCLIENTAREAANIMATION` writes a `BOOL` into `anim`.
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some(&mut anim as *mut _ as *mut core::ffi::c_void),
                Default::default(),
            );
        }
        let mut power = SYSTEM_POWER_STATUS::default();
        // SAFETY: `GetSystemPowerStatus` writes into `power`.
        let on_battery = unsafe { GetSystemPowerStatus(&mut power).is_ok() } && power.ACLineStatus == 0;
        Self {
            animations_enabled: anim.as_bool(),
            on_battery,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Marquee {
    shown: String,
    room: f32,
    start_ms: u64,
    moving: bool,
    last_env_ms: u64,
    cached_env: Option<MarqueeEnvironment>,
    environment_override: Option<MarqueeEnvironment>,
}

impl Default for Marquee {
    fn default() -> Self {
        Self::new()
    }
}

impl Marquee {
    pub fn new() -> Self {
        Self {
            shown: String::new(),
            room: 0.0,
            start_ms: 0,
            moving: false,
            last_env_ms: 0,
            cached_env: None,
            environment_override: None,
        }
    }

    #[inline]
    pub fn moving(&self) -> bool {
        self.moving
    }

    #[inline]
    pub fn rest(&mut self) {
        self.moving = false;
        self.shown.clear();
    }

    pub fn set_environment_override(&mut self, env: MarqueeEnvironment, _now_ms: u64) {
        self.environment_override = Some(env);
    }

    pub fn clear_environment_override(&mut self) {
        self.environment_override = None;
    }

    fn environment(&mut self, now_ms: u64) -> MarqueeEnvironment {
        if let Some(env) = self.environment_override {
            return env;
        }
        if let Some(env) = self.cached_env
            && now_ms.saturating_sub(self.last_env_ms) < SYSTEM_STATUS_TTL_MS
        {
            return env;
        }
        let fresh = MarqueeEnvironment::query_system();
        self.cached_env = Some(fresh);
        self.last_env_ms = now_ms;
        fresh
    }

    /// Computes horizontal scroll offset (`Marquee.cpp:12-35`) without needing D2D.
    pub fn offset_with_env(
        &mut self,
        text: &str,
        box_width: f32,
        natural_width: f32,
        now_ms: u64,
        env: MarqueeEnvironment,
    ) -> f32 {
        let distance = (natural_width - box_width) as f64;
        if distance <= 0.5 || box_width <= 1.0 {
            self.rest();
            return 0.0;
        }
        if self.shown != text || (box_width - self.room).abs() > 0.5 {
            self.shown = text.to_owned();
            self.room = box_width;
            self.start_ms = now_ms;
        }
        let travel = distance / SPEED_DIP_PER_SEC;
        let cycle = REST_SECONDS * 2.0 + travel * 2.0;
        let elapsed = (now_ms.saturating_sub(self.start_ms)) as f64 / 1000.0;
        let done = env.on_battery && elapsed >= cycle;
        let phase = elapsed % cycle;

        let offset = if !env.animations_enabled || done || phase < REST_SECONDS {
            0.0
        } else if phase < REST_SECONDS + travel {
            (phase - REST_SECONDS) * SPEED_DIP_PER_SEC
        } else if phase < REST_SECONDS * 2.0 + travel {
            distance
        } else {
            (distance - (phase - (REST_SECONDS * 2.0 + travel)) * SPEED_DIP_PER_SEC).max(0.0)
        };
        self.moving = env.animations_enabled && !done;
        offset as f32
    }

    /// Draws `text` scrolled inside `box_rect` (`Marquee.cpp:10-39`).
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        ctx: &ID2D1DeviceContext,
        write_factory: &IDWriteFactory,
        formats: &mut TextFormatCache,
        paint_cache: &mut PaintCache,
        generation: DeviceGeneration,
        text: &str,
        size: f32,
        weight: u32,
        box_rect: Rect,
        color: Color,
        centred: bool,
        now_ms: u64,
    ) -> WinResult<()> {
        let align = if centred {
            TextAlign::Center
        } else {
            TextAlign::Leading
        };
        let fmt = formats.message(write_factory, size, weight, align, false)?;
        let natural = measure_text_width(write_factory, &fmt, text);
        let width = box_rect.width();
        let env = self.environment(now_ms);
        let offset = self.offset_with_env(text, width, natural, now_ms, env);

        if natural - width <= 0.5 || width <= 1.0 {
            return draw_text(ctx, paint_cache, generation, text, &fmt, box_rect, color);
        }

        let lead_fmt = formats.message(write_factory, size, weight, TextAlign::Leading, false)?;
        let d2_clip = D2D_RECT_F {
            left: box_rect.left,
            top: box_rect.top,
            right: box_rect.right,
            bottom: box_rect.bottom,
        };
        let _clip = ClipGuard::push(ctx, &d2_clip, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        let scrolled_rect = Rect::from_ltrb(
            box_rect.left - offset,
            box_rect.top,
            box_rect.left - offset + natural + 2.0,
            box_rect.bottom,
        );
        draw_text(
            ctx,
            paint_cache,
            generation,
            text,
            &lead_fmt,
            scrolled_rect,
            color,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marquee_pauses_scrolls_returns_and_stops_on_battery() {
        let mut mq = Marquee::new();
        let ac = MarqueeEnvironment {
            animations_enabled: true,
            on_battery: false,
        };
        // Text 150 DIP in 100 DIP box -> distance = 50, travel = 2.0s, cycle = 6.4s.
        assert_eq!(mq.offset_with_env("Long track title", 100.0, 150.0, 0, ac), 0.0);
        assert!(mq.moving());
        // Mid-scroll at 2.2s (= 1.2s rest + 1.0s scroll -> 25 DIP).
        let mid = mq.offset_with_env("Long track title", 100.0, 150.0, 2200, ac);
        assert!((mid - 25.0).abs() < 1e-2);

        let battery = MarqueeEnvironment {
            animations_enabled: true,
            on_battery: true,
        };
        mq.rest();
        let _ = mq.offset_with_env("Long track title", 100.0, 150.0, 0, battery);
        // After full cycle (6.5s >= 6.4s) on battery, stops moving at start.
        let ended = mq.offset_with_env("Long track title", 100.0, 150.0, 6500, battery);
        assert_eq!(ended, 0.0);
        assert!(!mq.moving());
    }

    #[test]
    fn repro_marquee_environment_override_not_clobbered_after_2s() {
        let mut mq = Marquee::new();
        let forced_off = MarqueeEnvironment {
            animations_enabled: false,
            on_battery: true,
        };
        mq.set_environment_override(forced_off, 0);
        // After 2000ms TTL, environment(3000) must still keep the explicit override rather than overwriting it with query_system()!
        let got = mq.environment(3000);
        assert_eq!(got, forced_off, "explicit override was overwritten after 2s TTL");
    }
}

//! Non-blocking VSync/CompositorClock frame pacer with cached QPC frequency and Win32 message pumping.
//!
//! Replaces `native/src/gfx/FramePacer.h` and `native/src/gfx/FramePacer.cpp`, fixing:
//! - repeated `QueryPerformanceFrequency` calls (`FrameClock.cpp:39,48,75`);
//! - raw leaking `new State` singleton (`FramePacer.cpp:28`);
//! - UI-thread message blocking during 60 Hz limit waits (`FrameClock.cpp:164`, §5.1-3).

use std::mem::size_of;
use std::sync::OnceLock;

use windows::Win32::Foundation::{HANDLE, WAIT_FAILED};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput};
use windows::Win32::Graphics::Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::WindowsAndMessaging::{
    MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, QS_ALLINPUT,
};
use windows::core::{PCSTR, PCWSTR};

use crate::frame_clock::FrameClock;

type CompositorClockFn = unsafe extern "system" fn(u32, *const HANDLE, u32) -> u32;

static QPC_FREQUENCY: OnceLock<i64> = OnceLock::new();

/// Returns the cached `QueryPerformanceFrequency` value (queried once per process, §5.1-3).
#[inline]
pub fn qpc_frequency() -> i64 {
    *QPC_FREQUENCY.get_or_init(|| {
        let mut freq = 0i64;
        // SAFETY: `freq` is a valid aligned `i64` out-pointer.
        unsafe {
            let _ = QueryPerformanceFrequency(&mut freq);
        }
        freq.max(1)
    })
}

/// Reads the current `QueryPerformanceCounter` tick value.
#[inline]
pub fn qpc_now() -> i64 {
    let mut counter = 0i64;
    // SAFETY: `counter` is a valid aligned `i64` out-pointer.
    unsafe {
        let _ = QueryPerformanceCounter(&mut counter);
    }
    counter
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacingMethod {
    CompositorClock,
    VBlank,
    Sleep,
}

impl PacingMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CompositorClock => "compositor-clock",
            Self::VBlank => "vblank",
            Self::Sleep => "sleep",
        }
    }
}

/// Owned frame pacer without global leaked pointers (`FramePacer.cpp:28-59`).
pub struct FramePacer {
    compositor_clock: Option<CompositorClockFn>,
    output: Option<IDXGIOutput>,
    interval_ms: u32,
    method: PacingMethod,
}

impl Default for FramePacer {
    fn default() -> Self {
        Self::new()
    }
}

impl FramePacer {
    pub fn new() -> Self {
        let _ = qpc_frequency();
        let compositor_clock = resolve_compositor_clock();
        let mut output = None;
        let method = if compositor_clock.is_some() {
            PacingMethod::CompositorClock
        } else if let Some(dxgi_out) = primary_dxgi_output() {
            output = Some(dxgi_out);
            PacingMethod::VBlank
        } else {
            PacingMethod::Sleep
        };

        let mut interval_ms = 16u32;
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        // SAFETY: `mode` has `dmSize` initialized and `lpszDeviceName` is null for primary display.
        if unsafe { EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut mode).as_bool() }
            && mode.dmDisplayFrequency > 1
        {
            interval_ms = (1000 / mode.dmDisplayFrequency).max(1);
        }

        tracing::info!(method = method.as_str(), interval_ms, "FramePacer initialized");
        Self {
            compositor_clock,
            output,
            interval_ms,
            method,
        }
    }

    #[inline]
    pub fn method(&self) -> PacingMethod {
        self.method
    }

    #[inline]
    pub fn interval_ms(&self) -> u32 {
        self.interval_ms
    }

    /// Waits for one compositor/display frame while keeping a 100 ms timeout guard.
    pub fn wait_frame(&self) {
        if let Some(wait_fn) = self.compositor_clock {
            // SAFETY: `DCompositionWaitForCompositorClock(0, null, 100)` waits up to 100 ms for the next frame.
            let res = unsafe { wait_fn(0, std::ptr::null(), 100) };
            if res != WAIT_FAILED.0 {
                return;
            }
        }
        if let Some(output) = &self.output {
            // SAFETY: `IDXGIOutput::WaitForVBlank` blocks until next vertical blank on primary display.
            if unsafe { output.WaitForVBlank().is_ok() } {
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(u64::from(
            self.interval_ms.max(1),
        )));
    }

    /// Waits until the next frame deadline (respecting 60 Hz limit) while waking immediately on Win32 messages.
    ///
    /// Replaces both blocking `FramePacer::Wait()` and fixed-4ms polling (`FrameClock.cpp:164`, §1.5-E #17) so
    /// Win32 input/paint messages never stall and only the remaining deadline duration is waited.
    pub fn wait_pumping(
        &self,
        clock: &FrameClock,
        mut pump_messages: impl FnMut() -> bool,
    ) -> bool {
        if !pump_messages() {
            return false;
        }
        let freq = qpc_frequency();
        let initial_wait_ms = clock.remaining_frame_wait_ms(qpc_now(), freq, self.interval_ms);
        if initial_wait_ms > 0 {
            // SAFETY: no object handles passed; waits only up to remaining deadline or `QS_ALLINPUT` message arrival.
            unsafe {
                let _ = MsgWaitForMultipleObjectsEx(
                    None,
                    initial_wait_ms,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                );
            }
            if !pump_messages() {
                return false;
            }
        }
        while clock.is_early_60hz(qpc_now(), freq) {
            let rem_ms = clock.remaining_60hz_wait_ms(qpc_now(), freq).max(1);
            // SAFETY: no object handles passed; waits only the remaining 60 Hz deadline and wakes on `QS_ALLINPUT`.
            unsafe {
                let _ = MsgWaitForMultipleObjectsEx(None, rem_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }
            if !pump_messages() {
                return false;
            }
        }
        true
    }
}

fn resolve_compositor_clock() -> Option<CompositorClockFn> {
    let name = otb_core::text::to_wide_null("dcomp.dll");
    // SAFETY: `name` is NUL-terminated UTF-16; `GetProcAddress` looks up `"DCompositionWaitForCompositorClock"`.
    unsafe {
        let module = GetModuleHandleW(PCWSTR(name.as_ptr()))
            .or_else(|_| LoadLibraryW(PCWSTR(name.as_ptr())))
            .ok()?;
        let proc = GetProcAddress(module, PCSTR(c"DCompositionWaitForCompositorClock".as_ptr().cast()))?;
        Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            CompositorClockFn,
        >(proc))
    }
}

fn primary_dxgi_output() -> Option<IDXGIOutput> {
    // SAFETY: standard DXGI factory/adapter/output enumeration.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let adapter = factory.EnumAdapters1(0).ok()?;
        adapter.EnumOutputs(0).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qpc_frequency_is_cached_and_positive() {
        let f1 = qpc_frequency();
        let f2 = qpc_frequency();
        assert!(f1 > 0);
        assert_eq!(f1, f2);
        assert!(qpc_now() > 0);
    }

    #[test]
    fn frame_pacer_initializes_cleanly() {
        let pacer = FramePacer::new();
        assert!(pacer.interval_ms() >= 1);
    }

    #[test]
    fn repro_wait_pumping_pumps_pending_message_before_blocking_wait() {
        let pacer = FramePacer::new();
        let clock = FrameClock::new();
        // Force a posted Win32 message on this thread before calling wait_pumping.
        // `pump_messages` returns false immediately on first pump -> should NOT wait a whole VBlank/compositor interval (~8-16ms).
        // SAFETY: `PostThreadMessageW` posts `WM_NULL` to the calling thread's message queue.
        unsafe {
            let tid = windows::Win32::System::Threading::GetCurrentThreadId();
            let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                tid,
                windows::Win32::UI::WindowsAndMessaging::WM_NULL,
                windows::Win32::Foundation::WPARAM(0),
                windows::Win32::Foundation::LPARAM(0),
            );
        }
        let mut pumped = false;
        let t0 = std::time::Instant::now();
        let cont = pacer.wait_pumping(&clock, || {
            pumped = true;
            false
        });
        let elapsed = t0.elapsed();
        assert!(!cont);
        assert!(pumped, "pump_messages must be called before blocking wait");
        assert!(
            elapsed < std::time::Duration::from_millis(5),
            "wait_pumping stalled {elapsed:?} in wait_frame before checking pending messages"
        );
    }

    #[test]
    fn wait_pumping_waits_remaining_60hz_deadline_not_fixed_4ms() {
        let mut clock = FrameClock::new();
        clock.set_limit_60hz(true);
        let freq = 10_000_000i64;
        let _h = clock.spawn_fn(|_, _| crate::frame_clock::StepControl::Continue);
        // Set `last_ticks` to 10 ms ago: 1/66s is ~15.15 ms -> remaining is ~6 ms (not fixed 4 ms).
        let base = 1_000_000_000i64;
        clock.tick_qpc(base, freq);
        let elapsed_10ms = base + freq / 100;
        let rem = clock.remaining_60hz_wait_ms(elapsed_10ms, freq);
        assert!((5..=7).contains(&rem), "expected ~6 ms remaining, got {rem} ms");
    }
}

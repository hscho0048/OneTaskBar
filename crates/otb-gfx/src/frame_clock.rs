//! Zero-allocation per-frame `SlotMap` animation clock with RAII cancellation handles.
//!
//! Replaces `native/src/gfx/FrameClock.h` and `native/src/gfx/FrameClock.cpp`, eliminating:
//! - the per-tick `std::vector<Entry>` heap copy and `mutable`-lambda trap (§5.1-1);
//! - double-applied `style::Pace()` multiplication (§5.1-2);
//! - the reversed `min(raw_dt, 0.1) * pace` clamp order (§5.1-2);
//! - per-call `QueryPerformanceFrequency` syscalls (§5.1-3).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use slotmap::{SlotMap, new_key_type};

new_key_type! {
    /// Generational key for a task registered in `FrameClock`.
    pub struct AnimId;
}

/// Control flow returned by an animation task on each frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepControl {
    Continue,
    Finish,
}

/// Frame-driven animation task whose state lives inside `self` (no closure capture trap).
pub trait AnimTask {
    fn step(&mut self, dt_seconds: f64) -> StepControl;
}

impl<F> AnimTask for F
where
    F: FnMut(f64) -> StepControl,
{
    fn step(&mut self, dt_seconds: f64) -> StepControl {
        (self)(dt_seconds)
    }
}

/// RAII handle that cancels its animation task automatically on `Drop` (§6.2 #2, #3).
#[derive(Debug)]
pub struct AnimHandle {
    id: AnimId,
    cancelled: Arc<AtomicBool>,
}

impl AnimHandle {
    #[inline]
    pub fn id(&self) -> AnimId {
        self.id
    }

    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// Cancels the task explicitly (also runs automatically on `Drop`).
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

impl Drop for AnimHandle {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct AnimSlot {
    task: Option<Box<dyn AnimTask>>,
    cancelled: Arc<AtomicBool>,
}

struct DeferredJob {
    key: u64,
    work: Option<Box<dyn FnOnce()>>,
}

/// Single-threaded VSync animation scheduler with in-place `SlotMap` iteration.
pub struct FrameClock {
    slots: SlotMap<AnimId, AnimSlot>,
    active_ids: Vec<AnimId>,
    pending_remove: Vec<AnimId>,
    later: Vec<DeferredJob>,
    ticking: bool,
    frames: u64,
    pace: f64,
    max_dt: f64,
    limited_60hz: bool,
    last_ticks: Option<i64>,
    paced_seconds: f64,
}

impl Default for FrameClock {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameClock {
    pub const DEFAULT_FIRST_DT: f64 = 1.0 / 120.0;
    pub const DEFAULT_MAX_DT: f64 = 0.1;

    pub fn new() -> Self {
        Self {
            slots: SlotMap::with_key(),
            active_ids: Vec::with_capacity(32),
            pending_remove: Vec::with_capacity(16),
            later: Vec::with_capacity(16),
            ticking: false,
            frames: 0,
            pace: 1.0,
            max_dt: Self::DEFAULT_MAX_DT,
            limited_60hz: false,
            last_ticks: None,
            paced_seconds: 0.0,
        }
    }

    /// Sets the single global animation speed factor (50%–200% => `0.5..=2.0`, clamped to `0.25..=4.0`).
    ///
    /// Replaces both `FrameClock::SetPace` and the removed `style::Pace()` (§5.1-2).
    pub fn set_pace(&mut self, value: f64) {
        if value.is_finite() {
            self.pace = value.clamp(0.25, 4.0);
        }
    }

    #[inline]
    pub fn pace(&self) -> f64 {
        self.pace
    }

    pub fn set_limit_60hz(&mut self, limited: bool) {
        self.limited_60hz = limited;
    }

    #[inline]
    pub fn is_limited_60hz(&self) -> bool {
        self.limited_60hz
    }

    #[inline]
    pub fn frames(&self) -> u64 {
        self.frames
    }

    #[inline]
    pub fn paced_seconds(&self) -> f64 {
        self.paced_seconds
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.slots
            .values()
            .any(|slot| !slot.cancelled.load(Ordering::Acquire))
    }

    #[inline]
    pub fn active_count(&self) -> usize {
        self.slots
            .values()
            .filter(|slot| !slot.cancelled.load(Ordering::Acquire))
            .count()
    }

    /// Registers a new animation task and returns an RAII `AnimHandle`.
    pub fn spawn(&mut self, task: impl AnimTask + 'static) -> AnimHandle {
        self.spawn_boxed(Box::new(task))
    }

    /// Registers an already-boxed animation task and returns an RAII `AnimHandle`.
    pub fn spawn_boxed(&mut self, task: Box<dyn AnimTask>) -> AnimHandle {
        if self.active_ids.is_empty() {
            self.last_ticks = None;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let id = self.slots.insert(AnimSlot {
            task: Some(task),
            cancelled: Arc::clone(&cancelled),
        });
        self.active_ids.push(id);
        AnimHandle { id, cancelled }
    }

    /// Replaces the task behind an existing `handle` if still alive, or spawns a new one otherwise.
    pub fn restart(&mut self, handle: Option<AnimHandle>, task: impl AnimTask + 'static) -> AnimHandle {
        if let Some(prev) = handle {
            prev.cancel();
        }
        self.spawn(task)
    }

    /// Explicit cancellation by `AnimId`.
    pub fn stop(&mut self, id: AnimId) {
        if let Some(slot) = self.slots.get(id) {
            slot.cancelled.store(true, Ordering::Release);
            if !self.ticking {
                self.reclaim_one(id);
            } else {
                self.pending_remove.push(id);
            }
        }
    }

    pub fn is_running(&self, id: AnimId) -> bool {
        self.slots
            .get(id)
            .is_some_and(|slot| !slot.cancelled.load(Ordering::Acquire))
    }

    /// Returns `true` when 60 Hz limit is active and `< 1/66` s has elapsed since `last_ticks`.
    pub fn is_early_60hz(&self, now_ticks: i64, qpc_freq: i64) -> bool {
        if !self.limited_60hz || qpc_freq <= 0 {
            return false;
        }
        let Some(last) = self.last_ticks else {
            return false;
        };
        let elapsed = (now_ticks.saturating_sub(last) as f64) / (qpc_freq as f64);
        elapsed < (1.0 / 66.0)
    }

    /// Advances all active tasks using QPC tick delta (`FrameClock.cpp:72-98`).
    pub fn tick_qpc(&mut self, now_ticks: i64, qpc_freq: i64) {
        let raw_dt = match self.last_ticks {
            Some(last) if qpc_freq > 0 => {
                (now_ticks.saturating_sub(last) as f64) / (qpc_freq as f64)
            }
            _ => Self::DEFAULT_FIRST_DT,
        };
        self.last_ticks = Some(now_ticks);
        self.tick_dt(raw_dt);
    }

    /// Advances all active tasks in place by `raw_dt_seconds`, applying `pace` and clamping to `max_dt`
    /// in the fixed order `min(raw_dt * pace, max_dt)` (§5.1-2).
    ///
    /// Performs **zero heap allocations** during steady-state ticking.
    pub fn tick_dt(&mut self, raw_dt_seconds: f64) {
        let safe_raw = if raw_dt_seconds.is_finite() && raw_dt_seconds > 0.0 {
            raw_dt_seconds
        } else {
            0.0
        };
        let dt = (safe_raw * self.pace).min(self.max_dt);
        self.paced_seconds += dt;
        self.frames += 1;

        self.ticking = true;
        let count = self.active_ids.len();
        for i in 0..count {
            let id = self.active_ids[i];
            let Some(slot) = self.slots.get_mut(id) else {
                self.pending_remove.push(id);
                continue;
            };
            if slot.cancelled.load(Ordering::Acquire) {
                self.pending_remove.push(id);
                continue;
            }
            let Some(mut task) = slot.task.take() else {
                continue;
            };
            let control = task.step(dt);
            if let Some(slot) = self.slots.get_mut(id) {
                let cancelled = slot.cancelled.load(Ordering::Acquire);
                if control == StepControl::Continue && !cancelled {
                    slot.task = Some(task);
                } else {
                    slot.cancelled.store(true, Ordering::Release);
                    self.pending_remove.push(id);
                }
            }
        }
        self.ticking = false;

        // Reclaim finished/cancelled entries in place without shrinking backing capacity.
        while let Some(id) = self.pending_remove.pop() {
            self.reclaim_one(id);
        }

        // Flush deferred end-of-frame work without releasing `later`'s allocation.
        for i in 0..self.later.len() {
            if let Some(work) = self.later[i].work.take() {
                work();
            }
        }
        self.later.clear();
    }

    /// Schedules `work` once per `key` at the end of the current frame (or runs immediately outside a tick).
    pub fn later(&mut self, key: u64, work: impl FnOnce() + 'static) {
        if !self.ticking {
            work();
            return;
        }
        for job in &mut self.later {
            if job.key == key {
                job.work = Some(Box::new(work));
                return;
            }
        }
        self.later.push(DeferredJob {
            key,
            work: Some(Box::new(work)),
        });
    }

    fn reclaim_one(&mut self, id: AnimId) {
        self.slots.remove(id);
        if let Some(pos) = self.active_ids.iter().position(|&x| x == id) {
            self.active_ids.swap_remove(pos);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::atomic::AtomicU32;
    use std::sync::atomic::AtomicUsize;

    struct CountingAlloc;

    static ALLOC_COUNT: AtomicUsize = AtomicUsize::new(0);
    static TARGET_TID: AtomicU32 = AtomicU32::new(0);

    #[inline]
    fn current_tid() -> u32 {
        // SAFETY: `GetCurrentThreadId` reads the current thread ID from TEB with no allocations or side effects.
        unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }
    }

    // SAFETY: delegates directly to `System` allocator and counts calls only on the test thread with `TARGET_TID`.
    unsafe impl GlobalAlloc for CountingAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let target = TARGET_TID.load(Ordering::Relaxed);
            if target != 0 && current_tid() == target {
                ALLOC_COUNT.fetch_add(1, Ordering::Relaxed);
            }
            // SAFETY: forwards caller-provided valid `Layout` to the standard system allocator.
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: forwards caller-allocated `ptr` and `layout` to the standard system allocator.
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    #[global_allocator]
    static GLOBAL: CountingAlloc = CountingAlloc;

    struct CounterTask {
        ticks: Rc<Cell<u32>>,
        last_dt: Rc<Cell<f64>>,
    }

    impl AnimTask for CounterTask {
        fn step(&mut self, dt_seconds: f64) -> StepControl {
            self.ticks.set(self.ticks.get() + 1);
            self.last_dt.set(dt_seconds);
            StepControl::Continue
        }
    }

    #[test]
    fn zero_heap_allocations_at_120hz_and_handle_drop_cancels_step() {
        let mut clock = FrameClock::new();
        let ticks = Rc::new(Cell::new(0));
        let last_dt = Rc::new(Cell::new(0.0));

        let handle = clock.spawn(CounterTask {
            ticks: Rc::clone(&ticks),
            last_dt: Rc::clone(&last_dt),
        });
        // Warm 1 frame before counting allocations.
        clock.tick_dt(1.0 / 120.0);
        assert_eq!(ticks.get(), 1);

        ALLOC_COUNT.store(0, Ordering::SeqCst);
        TARGET_TID.store(current_tid(), Ordering::SeqCst);
        for _ in 0..120 {
            clock.tick_dt(1.0 / 120.0);
        }
        TARGET_TID.store(0, Ordering::SeqCst);

        assert_eq!(
            ALLOC_COUNT.load(Ordering::SeqCst),
            0,
            "FrameClock::tick_dt must perform zero heap allocations"
        );
        assert_eq!(ticks.get(), 121);

        // Dropping the RAII handle cancels immediately; subsequent ticks never call step().
        drop(handle);
        clock.tick_dt(1.0 / 120.0);
        assert_eq!(ticks.get(), 121);
        assert!(!clock.is_active());
    }

    #[test]
    fn pace_applies_before_max_dt_clamp() {
        let mut clock = FrameClock::new();
        clock.set_pace(2.0);
        let seen = Rc::new(Cell::new(0.0));
        let seen_clone = Rc::clone(&seen);
        let _h = clock.spawn(move |dt| {
            seen_clone.set(dt);
            StepControl::Continue
        });

        // 0.08 * 2.0 = 0.16 -> clamped to 0.10 (unlike C++ min(0.08, 0.1) * 2.0 = 0.16).
        clock.tick_dt(0.08);
        assert!((seen.get() - 0.10).abs() < 1e-9);
    }
}

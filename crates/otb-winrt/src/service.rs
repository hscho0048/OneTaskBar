//! Reusable lazy single-worker pub/sub bus and thread-local COM MTA guard.
//!
//! Zero background threads or timers exist when `subscriber_count() == 0`.
//! On the first `subscribe()`, one dedicated worker thread starts; when the last
//! `Subscription<S>` drops, shutdown is signaled over `crossbeam-channel` and the
//! worker is joined with a bounded deadline so shutdown never deadlocks indefinitely.

use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use parking_lot::{Mutex, RwLock};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

/// Per-thread RAII COM apartment guard (never placed in global static storage).
pub struct ComApartment {
    should_uninit: bool,
    _not_send_sync: PhantomData<*const ()>,
}

impl ComApartment {
    /// Initializes an MTA COM apartment on the calling worker thread.
    pub fn mta() -> Self {
        // SAFETY: initializes COM MTA on the current thread and records whether `CoUninitialize` is balanced.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let should_uninit = hr == S_OK || hr == S_FALSE;
        if hr.is_err() && hr != RPC_E_CHANGED_MODE {
            tracing::warn!(hresult = ?hr, "COM initialization returned unexpected failure");
        }
        Self {
            should_uninit,
            _not_send_sync: PhantomData,
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: balanced with `S_OK` / `S_FALSE` from `CoInitializeEx` on this same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Commands queued to a [`ServiceBus`] worker thread.
#[derive(Debug, Clone)]
pub enum BusCmd<C> {
    Refresh,
    User(C),
    Shutdown,
}

/// Worker loop callback contract driven by [`ServiceBus`].
pub trait WorkerDriver<S, C>: Send + 'static {
    /// Called once when the worker starts (subscriber count transitioned `0 -> 1`).
    fn start(&mut self, wake: Sender<BusCmd<C>>, cancel: Arc<AtomicBool>) -> Option<S>;
    /// Handles a queued command (`Refresh` or user command). Returns `Some(new_state)` to publish.
    fn handle(&mut self, cmd: BusCmd<C>) -> Option<S>;
    /// Called before the worker exits when subscriber count drops back to zero.
    fn stop(&mut self);
}

struct BusShared<S, C, D> {
    name: &'static str,
    init_com: bool,
    factory: Box<dyn Fn() -> D + Send + Sync>,
    state: RwLock<S>,
    subscribers: Mutex<Vec<(u64, Sender<S>)>>,
    next_id: AtomicUsize,
    active_count: AtomicUsize,
    worker_running: AtomicBool,
    lifecycle: Mutex<Option<WorkerHandle<C>>>,
}

struct WorkerHandle<C> {
    cmd_tx: Sender<BusCmd<C>>,
    cancel: Arc<AtomicBool>,
    done_rx: Receiver<()>,
    join: Option<JoinHandle<()>>,
}

/// Singleton-friendly lazy pub/sub service backed by one bounded worker thread.
pub struct ServiceBus<S, C, D> {
    shared: Arc<BusShared<S, C, D>>,
    join_timeout: Duration,
}

impl<S, C, D> ServiceBus<S, C, D>
where
    S: Clone + Send + Sync + 'static,
    C: Send + 'static,
    D: WorkerDriver<S, C>,
{
    pub fn new(
        name: &'static str,
        initial: S,
        init_com: bool,
        factory: impl Fn() -> D + Send + Sync + 'static,
    ) -> Self {
        Self {
            shared: Arc::new(BusShared {
                name,
                init_com,
                factory: Box::new(factory),
                state: RwLock::new(initial),
                subscribers: Mutex::new(Vec::new()),
                next_id: AtomicUsize::new(1),
                active_count: AtomicUsize::new(0),
                worker_running: AtomicBool::new(false),
                lifecycle: Mutex::new(None),
            }),
            join_timeout: Duration::from_secs(2),
        }
    }

    pub fn with_join_timeout(mut self, timeout: Duration) -> Self {
        self.join_timeout = timeout;
        self
    }

    /// Returns the latest cached snapshot without blocking the worker.
    pub fn snapshot(&self) -> S {
        self.shared.state.read().clone()
    }

    pub fn subscriber_count(&self) -> usize {
        self.shared.active_count.load(Ordering::Acquire)
    }

    pub fn is_worker_running(&self) -> bool {
        self.shared.worker_running.load(Ordering::Acquire)
    }

    /// Subscribes to state updates; starts the background worker lazily on `0 -> 1`.
    pub fn subscribe(&self) -> Subscription<S, C, D> {
        let (tx, rx) = crossbeam_channel::bounded(16);
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed) as u64;
        let snapshot = self.shared.state.read().clone();
        let _ = tx.try_send(snapshot);

        {
            let mut subs = self.shared.subscribers.lock();
            subs.push((id, tx));
            self.shared.active_count.store(subs.len(), Ordering::Release);
        }

        self.ensure_worker_started();

        Subscription {
            id,
            rx,
            shared: Arc::clone(&self.shared),
            join_timeout: self.join_timeout,
        }
    }

    /// Dispatches a user command if the worker is active; ignored cleanly when idle.
    pub fn send(&self, cmd: C) -> bool {
        let guard = self.shared.lifecycle.lock();
        if let Some(handle) = guard.as_ref() {
            handle.cmd_tx.send(BusCmd::User(cmd)).is_ok()
        } else {
            false
        }
    }

    pub fn request_refresh(&self) -> bool {
        let guard = self.shared.lifecycle.lock();
        if let Some(handle) = guard.as_ref() {
            handle.cmd_tx.try_send(BusCmd::Refresh).is_ok()
        } else {
            false
        }
    }

    fn ensure_worker_started(&self) {
        let mut lifecycle = self.shared.lifecycle.lock();
        if lifecycle.is_some() {
            return;
        }
        if self.shared.active_count.load(Ordering::Acquire) == 0 {
            return;
        }

        let (cmd_tx, cmd_rx) = crossbeam_channel::bounded::<BusCmd<C>>(64);
        let (done_tx, done_rx) = crossbeam_channel::bounded::<()>(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let shared = Arc::clone(&self.shared);
        let worker_shared = Arc::clone(&shared);
        let wake_tx = cmd_tx.clone();

        shared.worker_running.store(true, Ordering::Release);
        let spawn = thread::Builder::new()
            .name(format!("otb-{}", shared.name))
            .spawn(move || {
                let _com = worker_shared.init_com.then(ComApartment::mta);
                let mut driver = (worker_shared.factory)();
                if let Some(initial_state) = driver.start(wake_tx, worker_cancel.clone()) {
                    publish_state(&worker_shared, initial_state);
                }

                while !worker_cancel.load(Ordering::Acquire) {
                    match cmd_rx.recv() {
                        Ok(BusCmd::Shutdown) | Err(_) => break,
                        Ok(cmd) => {
                            if let Some(next_state) = driver.handle(cmd) {
                                publish_state(&worker_shared, next_state);
                            }
                        }
                    }
                }

                driver.stop();
                worker_shared.worker_running.store(false, Ordering::Release);
                let _ = done_tx.try_send(());
            });

        match spawn {
            Ok(join) => {
                *lifecycle = Some(WorkerHandle {
                    cmd_tx,
                    cancel,
                    done_rx,
                    join: Some(join),
                });
            }
            Err(err) => {
                shared.worker_running.store(false, Ordering::Release);
                tracing::error!(service = shared.name, error = %err, "failed to spawn service worker");
            }
        }
    }
}

fn publish_state<S, C, D>(shared: &BusShared<S, C, D>, state: S)
where
    S: Clone + Send + Sync + 'static,
{
    *shared.state.write() = state.clone();
    let mut subs = shared.subscribers.lock();
    subs.retain(|(_, tx)| match tx.try_send(state.clone()) {
        Ok(()) | Err(crossbeam_channel::TrySendError::Full(_)) => true,
        Err(crossbeam_channel::TrySendError::Disconnected(_)) => false,
    });
    shared.active_count.store(subs.len(), Ordering::Release);
}

fn stop_worker_if_idle<S, C, D>(shared: &BusShared<S, C, D>, timeout: Duration) {
    let handle_opt = {
        let mut lifecycle = shared.lifecycle.lock();
        if shared.active_count.load(Ordering::Acquire) > 0 {
            return;
        }
        lifecycle.take()
    };

    let Some(mut handle) = handle_opt else {
        return;
    };

    handle.cancel.store(true, Ordering::Release);
    let _ = handle.cmd_tx.try_send(BusCmd::Shutdown);
    drop(handle.cmd_tx);

    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            tracing::warn!(service = shared.name, "worker stop exceeded join timeout");
            break;
        }
        match handle.done_rx.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(()) => {
                if let Some(join) = handle.join.take() {
                    let _ = join.join();
                }
                break;
            }
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(join) = handle.join.take() {
                    let _ = join.join();
                }
                break;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Active subscription handle. Dropping the last handle stops the service worker.
pub struct Subscription<S, C, D>
where
    S: Clone + Send + Sync + 'static,
    C: Send + 'static,
    D: WorkerDriver<S, C>,
{
    id: u64,
    rx: Receiver<S>,
    shared: Arc<BusShared<S, C, D>>,
    join_timeout: Duration,
}

impl<S, C, D> Subscription<S, C, D>
where
    S: Clone + Send + Sync + 'static,
    C: Send + 'static,
    D: WorkerDriver<S, C>,
{
    pub fn receiver(&self) -> &Receiver<S> {
        &self.rx
    }
}

impl<S, C, D> Drop for Subscription<S, C, D>
where
    S: Clone + Send + Sync + 'static,
    C: Send + 'static,
    D: WorkerDriver<S, C>,
{
    fn drop(&mut self) {
        let is_now_empty = {
            let mut subs = self.shared.subscribers.lock();
            subs.retain(|(id, _)| *id != self.id);
            let len = subs.len();
            self.shared.active_count.store(len, Ordering::Release);
            len == 0
        };
        if is_now_empty {
            stop_worker_if_idle(&self.shared, self.join_timeout);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CountingDriver {
        stops: Arc<AtomicUsize>,
    }

    impl WorkerDriver<u32, u32> for CountingDriver {
        fn start(&mut self, _wake: Sender<BusCmd<u32>>, _cancel: Arc<AtomicBool>) -> Option<u32> {
            Some(1)
        }

        fn handle(&mut self, cmd: BusCmd<u32>) -> Option<u32> {
            match cmd {
                BusCmd::Refresh => Some(2),
                BusCmd::User(v) => Some(v),
                BusCmd::Shutdown => None,
            }
        }

        fn stop(&mut self) {
            self.stops.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn idle_service_has_no_worker_and_stops_when_last_subscriber_drops() {
        let stops = Arc::new(AtomicUsize::new(0));
        let stops_clone = Arc::clone(&stops);
        let bus = ServiceBus::new("test-bus", 0u32, false, move || CountingDriver {
            stops: Arc::clone(&stops_clone),
        });

        assert_eq!(bus.subscriber_count(), 0);
        assert!(!bus.is_worker_running());

        let sub1 = bus.subscribe();
        assert!(bus.is_worker_running());
        assert_eq!(bus.subscriber_count(), 1);

        let sub2 = bus.subscribe();
        assert_eq!(bus.subscriber_count(), 2);

        assert!(bus.send(42));
        let mut latest = 0;
        for _ in 0..3 {
            if let Ok(v) = sub1.receiver().recv_timeout(Duration::from_millis(500)) {
                latest = v;
                if latest == 42 {
                    break;
                }
            }
        }
        assert_eq!(latest, 42);

        drop(sub1);
        assert!(bus.is_worker_running());

        drop(sub2);
        assert_eq!(bus.subscriber_count(), 0);
        assert!(!bus.is_worker_running());
        assert_eq!(stops.load(Ordering::Relaxed), 1);
    }
}

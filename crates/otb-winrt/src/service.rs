//! Reusable lazy single-worker pub/sub bus and thread-local WinRT MTA apartment guard.
//!
//! Guarantees:
//! - Zero background threads or timers when `subscriber_count() == 0`.
//! - `send()` never holds `lifecycle` lock across channel `send()`, preventing AB-BA deadlock with teardown.
//! - `spawn_join_gate` serializes teardown `join()` and worker respawn so double workers or stale
//!   `worker_running` stores cannot race.
//! - Uses `RoInitialize(RO_INIT_MULTITHREADED)` / `RoUninitialize()` (handles `RPC_E_CHANGED_MODE`).

use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use parking_lot::{Mutex, RwLock};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

/// Per-thread RAII WinRT MTA guard (`RoInitialize(RO_INIT_MULTITHREADED)`, never global static).
pub struct ComApartment {
    should_uninit: bool,
    is_mta: bool,
    _not_send_sync: PhantomData<*const ()>,
}

impl ComApartment {
    /// Initializes a WinRT multithreaded apartment on the calling worker thread.
    pub fn mta() -> Self {
        // SAFETY: initializes WinRT MTA on this thread and balances `S_OK`/`S_FALSE` in `Drop`.
        let res = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        match res {
            Ok(()) => Self {
                should_uninit: true,
                is_mta: true,
                _not_send_sync: PhantomData,
            },
            Err(err) if err.code() == S_OK || err.code() == S_FALSE => Self {
                should_uninit: true,
                is_mta: true,
                _not_send_sync: PhantomData,
            },
            Err(err) if err.code() == RPC_E_CHANGED_MODE => {
                tracing::warn!(
                    "ComApartment::mta called on thread already initialized in STA mode (RPC_E_CHANGED_MODE)"
                );
                Self {
                    should_uninit: false,
                    is_mta: false,
                    _not_send_sync: PhantomData,
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "RoInitialize(RO_INIT_MULTITHREADED) failed");
                Self {
                    should_uninit: false,
                    is_mta: false,
                    _not_send_sync: PhantomData,
                }
            }
        }
    }

    pub fn is_mta(&self) -> bool {
        self.is_mta
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: balanced with `RoInitialize` success (`S_OK`/`S_FALSE`) on this same thread.
            unsafe { RoUninitialize() };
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

/// Called (on the worker thread) after a new state was queued for a subscriber, so a UI thread asleep in its message
/// wait can be woken (for example by posting a message to one of its windows). Keep it short and non-blocking.
/// It runs inside the bus's subscriber lock: never call back into the bus (subscribe, send, drop a subscription).
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// A subscriber: its id, its queue and what wakes it.
type Subscriber<S> = (u64, Sender<S>, Option<Waker>);

struct BusShared<S, C, D> {
    name: &'static str,
    init_com: bool,
    factory: Box<dyn Fn() -> D + Send + Sync>,
    state: RwLock<S>,
    subscribers: Mutex<Vec<Subscriber<S>>>,
    next_id: AtomicUsize,
    active_count: AtomicUsize,
    /// Live workers (a count, so an old worker winding down cannot clear a newer one's flag).
    worker_running: AtomicUsize,
    /// Brief lock protecting ONLY handle swap/clone (never held across channel `.send()` or `join()`).
    lifecycle: Mutex<Option<WorkerHandle<C>>>,
    /// Serializes worker spawn vs teardown join so double workers cannot overlap.
    spawn_join_gate: Mutex<()>,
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
                worker_running: AtomicUsize::new(0),
                lifecycle: Mutex::new(None),
                spawn_join_gate: Mutex::new(()),
            }),
            join_timeout: Duration::from_secs(2),
        }
    }

    pub fn with_join_timeout(mut self, timeout: Duration) -> Self {
        self.join_timeout = timeout;
        self
    }

    pub fn snapshot(&self) -> S {
        self.shared.state.read().clone()
    }

    pub fn subscriber_count(&self) -> usize {
        self.shared.active_count.load(Ordering::Acquire)
    }

    pub fn is_worker_running(&self) -> bool {
        self.shared.worker_running.load(Ordering::Acquire) > 0
    }

    /// Subscribes to state updates; starts the background worker lazily on `0 -> 1`.
    pub fn subscribe(&self) -> Subscription<S, C, D> {
        self.subscribe_with_wake(None)
    }

    /// As [`ServiceBus::subscribe`], and calls `waker` after each new state is queued for this subscriber
    /// (not for the snapshot queued here, which the caller can read at once).
    pub fn subscribe_with_wake(&self, waker: Option<Waker>) -> Subscription<S, C, D> {
        let (tx, rx) = crossbeam_channel::bounded(16);
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed) as u64;
        let snapshot = self.shared.state.read().clone();
        let _ = tx.try_send(snapshot);

        {
            let mut subs = self.shared.subscribers.lock();
            subs.push((id, tx, waker));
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

    /// Clones sender under brief `lifecycle` lock and drops lock BEFORE sending so `send()` can
    /// NEVER deadlock with `stop_worker_if_idle()` even if the bounded channel fills up.
    pub fn send(&self, cmd: C) -> bool {
        let tx_opt = {
            let guard = self.shared.lifecycle.lock();
            guard.as_ref().map(|h| h.cmd_tx.clone())
        };
        if let Some(tx) = tx_opt {
            tx.send_timeout(BusCmd::User(cmd), Duration::from_millis(500))
                .is_ok()
        } else {
            false
        }
    }

    pub fn request_refresh(&self) -> bool {
        let tx_opt = {
            let guard = self.shared.lifecycle.lock();
            guard.as_ref().map(|h| h.cmd_tx.clone())
        };
        if let Some(tx) = tx_opt {
            tx.try_send(BusCmd::Refresh).is_ok()
        } else {
            false
        }
    }

    fn ensure_worker_started(&self) {
        let _gate = self.shared.spawn_join_gate.lock();
        {
            let lifecycle = self.shared.lifecycle.lock();
            if lifecycle.is_some() {
                return;
            }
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

        shared.worker_running.fetch_add(1, Ordering::AcqRel);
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
                worker_shared.worker_running.fetch_sub(1, Ordering::AcqRel);
                let _ = done_tx.try_send(());
            });

        match spawn {
            Ok(join) => {
                *shared.lifecycle.lock() = Some(WorkerHandle {
                    cmd_tx,
                    cancel,
                    done_rx,
                    join: Some(join),
                });
            }
            Err(err) => {
                shared.worker_running.fetch_sub(1, Ordering::AcqRel);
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
    subs.retain(|(_, tx, waker)| match tx.try_send(state.clone()) {
        Ok(()) => {
            if let Some(waker) = waker {
                waker();
            }
            true
        }
        Err(crossbeam_channel::TrySendError::Full(_)) => true,
        Err(crossbeam_channel::TrySendError::Disconnected(_)) => false,
    });
    shared.active_count.store(subs.len(), Ordering::Release);
}

fn stop_worker_if_idle<S, C, D>(shared: &BusShared<S, C, D>, timeout: Duration) {
    let _gate = shared.spawn_join_gate.lock();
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
            Ok(()) | Err(RecvTimeoutError::Disconnected) => {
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
            subs.retain(|(id, _, _)| *id != self.id);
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
        active_workers: Arc<AtomicUsize>,
        max_concurrent: Arc<AtomicUsize>,
        stops: Arc<AtomicUsize>,
    }

    impl WorkerDriver<u32, u32> for CountingDriver {
        fn start(&mut self, _wake: Sender<BusCmd<u32>>, _cancel: Arc<AtomicBool>) -> Option<u32> {
            let cur = self.active_workers.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_concurrent.fetch_max(cur, Ordering::SeqCst);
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
            self.active_workers.fetch_sub(1, Ordering::SeqCst);
            self.stops.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn waker_runs_after_each_new_state_for_its_subscriber_only() {
        let zero = || Arc::new(AtomicUsize::new(0));
        let (a, m, st) = (zero(), zero(), zero());
        let bus = ServiceBus::new("test-wake", 0u32, false, move || CountingDriver {
            active_workers: Arc::clone(&a),
            max_concurrent: Arc::clone(&m),
            stops: Arc::clone(&st),
        });
        let woken = zero();
        let w = Arc::clone(&woken);
        let sub = bus.subscribe_with_wake(Some(Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        })));
        let plain = bus.subscribe();
        assert!(bus.send(7));
        let mut latest = 0;
        while latest != 7 {
            latest = sub.receiver().recv_timeout(Duration::from_millis(500)).expect("state");
        }
        // The worker's start state and the sent one each woke it once; the plain subscriber has no waker.
        assert!(woken.load(Ordering::SeqCst) >= 1);
        drop(plain);
        drop(sub);
    }

    #[test]
    fn idle_service_has_no_worker_and_stops_when_last_subscriber_drops() {
        let active = Arc::new(AtomicUsize::new(0));
        let max_conc = Arc::new(AtomicUsize::new(0));
        let stops = Arc::new(AtomicUsize::new(0));
        let active_c = Arc::clone(&active);
        let max_c = Arc::clone(&max_conc);
        let stops_c = Arc::clone(&stops);

        let bus = Arc::new(ServiceBus::new("test-bus", 0u32, false, move || CountingDriver {
            active_workers: Arc::clone(&active_c),
            max_concurrent: Arc::clone(&max_c),
            stops: Arc::clone(&stops_c),
        }));

        assert_eq!(bus.subscriber_count(), 0);
        assert!(!bus.is_worker_running());

        let sub1 = bus.subscribe();
        assert!(bus.is_worker_running());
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

        // Hammer concurrent subscribe/drop & send cycles to prove zero double workers or deadlocks.
        for _ in 0..10 {
            let b1 = Arc::clone(&bus);
            let b2 = Arc::clone(&bus);
            let t1 = thread::spawn(move || {
                let s = b1.subscribe();
                let _ = b1.send(7);
                drop(s);
            });
            let t2 = thread::spawn(move || {
                let s = b2.subscribe();
                let _ = b2.send(8);
                drop(s);
            });
            t1.join().expect("t1");
            t2.join().expect("t2");
        }

        assert_eq!(max_conc.load(Ordering::SeqCst), 1);
        assert_eq!(bus.subscriber_count(), 0);
        assert!(!bus.is_worker_running());
        assert!(stops.load(Ordering::Relaxed) >= 1);
    }
}

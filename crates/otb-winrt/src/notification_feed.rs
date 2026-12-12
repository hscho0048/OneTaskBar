//! Singleton notification feed service (`native/src/system/NotificationFeed.cpp:129-406`, §6.2 #12).
//!
//! Live Windows `UserNotificationListener` requires a packaged app identity and therefore runs via
//! [`FakeNotificationBackend`] in unpackaged tests (`NotificationFeed.cpp:340`).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crossbeam_channel::Sender;
use parking_lot::Mutex;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::Management::{
    UserNotificationListener, UserNotificationListenerAccessStatus,
};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds};
use windows::Win32::Foundation::APPMODEL_ERROR_NO_PACKAGE;
use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;

use crate::service::{BusCmd, ServiceBus, Subscription, WorkerDriver};

/// Maximum number of notification items allowed rich Buds artwork (`NotificationFeed.cpp:207`).
pub const MAX_BUDS_RICH_ITEMS: usize = 6;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NotificationAccess {
    #[default]
    Unknown,
    Allowed,
    Denied,
    Unspecified,
    Unavailable,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotificationItem {
    pub id: u32,
    pub app_id: String,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub created_ticks: i64,
    pub rich_buds: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotificationState {
    pub version: u64,
    pub access: NotificationAccess,
    pub items: Vec<NotificationItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationCommand {
    RequestAccess,
    Remove(u32),
    ClearAll,
}

pub trait NotificationBackend: Send + 'static {
    fn attach(&mut self, wake: Sender<BusCmd<NotificationCommand>>);
    fn read_state(&mut self, prev: &NotificationState) -> NotificationState;
    fn send_command(&mut self, cmd: NotificationCommand);
    fn detach(&mut self);
}

/// Checks whether the current process has MSIX/Sparse Package Identity (`NotificationFeed.cpp:340`).
pub fn has_package_identity() -> bool {
    let mut len = 0u32;
    // SAFETY: queries buffer size only (`lpPackageFamilyName` is null).
    let err = unsafe { GetCurrentPackageFamilyName(&mut len, None) };
    err != APPMODEL_ERROR_NO_PACKAGE && len > 0
}

#[derive(Default)]
struct ListenerHandles {
    listener: Option<UserNotificationListener>,
    changed_token: Option<i64>,
}

pub struct WinRtNotificationBackend {
    handles: Arc<Mutex<ListenerHandles>>,
    wake: Option<Sender<BusCmd<NotificationCommand>>>,
}

impl WinRtNotificationBackend {
    pub fn new() -> Self {
        Self {
            handles: Arc::new(Mutex::new(ListenerHandles::default())),
            wake: None,
        }
    }
}

impl Default for WinRtNotificationBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationBackend for WinRtNotificationBackend {
    fn attach(&mut self, wake: Sender<BusCmd<NotificationCommand>>) {
        self.wake = Some(wake.clone());
        if !has_package_identity() {
            tracing::info!("notifications: no package identity; feed unavailable");
            return;
        }
        let Ok(listener) = UserNotificationListener::Current() else {
            return;
        };
        let token = listener
            .NotificationChanged(&TypedEventHandler::new(move |_, _| {
                let _ = wake.try_send(BusCmd::Refresh);
                Ok(())
            }))
            .ok();
        let mut guard = self.handles.lock();
        guard.listener = Some(listener);
        guard.changed_token = token;
    }

    fn read_state(&mut self, prev: &NotificationState) -> NotificationState {
        let (listener, has_token) = {
            let guard = self.handles.lock();
            (guard.listener.clone(), guard.changed_token.is_some())
        };
        let Some(listener) = listener else {
            return NotificationState {
                version: prev.version + 1,
                access: NotificationAccess::Unavailable,
                items: Vec::new(),
            };
        };

        if !has_token && let Some(wake) = self.wake.clone() {
            let token = listener
                .NotificationChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = wake.try_send(BusCmd::Refresh);
                    Ok(())
                }))
                .ok();
            let mut guard = self.handles.lock();
            guard.changed_token = token;
        }

        let access = match listener.GetAccessStatus() {
            Ok(UserNotificationListenerAccessStatus::Allowed) => NotificationAccess::Allowed,
            Ok(UserNotificationListenerAccessStatus::Denied) => NotificationAccess::Denied,
            Ok(UserNotificationListenerAccessStatus::Unspecified) => NotificationAccess::Unspecified,
            Err(_) => NotificationAccess::Unavailable,
            _ => NotificationAccess::Unknown,
        };
        if access != NotificationAccess::Allowed {
            return NotificationState {
                version: prev.version + 1,
                access,
                items: Vec::new(),
            };
        }

        let mut items = Vec::new();
        if let Ok(op) = listener.GetNotificationsAsync(NotificationKinds::Toast)
            && let Ok(list) = op.join()
            && let Ok(count) = list.Size()
        {
            for i in 0..count {
                let Ok(notice) = list.GetAt(i) else {
                    continue;
                };
                let id = notice.Id().unwrap_or(0);
                let created_ticks = notice
                    .CreationTime()
                    .map(|dt| dt.UniversalTime)
                    .unwrap_or(0);
                let mut app_id = String::new();
                let mut app_name = String::new();
                if let Ok(app_info) = notice.AppInfo() {
                    app_id = app_info
                        .AppUserModelId()
                        .map(|h| h.to_string_lossy())
                        .unwrap_or_default();
                    if let Ok(display) = app_info.DisplayInfo() {
                        app_name = display
                            .DisplayName()
                            .map(|h| h.to_string_lossy())
                            .unwrap_or_default();
                    }
                }
                let mut title = String::new();
                let mut body = String::new();
                if let Ok(notif) = notice.Notification()
                    && let Ok(visual) = notif.Visual()
                    && let Ok(template) = KnownNotificationBindings::ToastGeneric()
                    && let Ok(binding) = visual.GetBinding(&template)
                    && let Ok(texts) = binding.GetTextElements()
                    && let Ok(tcount) = texts.Size()
                {
                    for idx in 0..tcount {
                        let Ok(elem) = texts.GetAt(idx) else {
                            continue;
                        };
                        let Ok(line_h) = elem.Text() else {
                            continue;
                        };
                        let line = line_h.to_string_lossy();
                        if idx == 0 {
                            title = line;
                        } else {
                            if !body.is_empty() {
                                body.push('\n');
                            }
                            body.push_str(&line);
                        }
                    }
                }
                items.push(NotificationItem {
                    id,
                    app_id,
                    app_name,
                    title,
                    body,
                    created_ticks,
                    rich_buds: false,
                });
            }
        }
        items.sort_by(|a, b| b.created_ticks.cmp(&a.created_ticks));
        let mut rich_count = 0usize;
        for item in &mut items {
            if is_samsung_buds_notification(item) && rich_count < MAX_BUDS_RICH_ITEMS {
                item.rich_buds = true;
                rich_count += 1;
            }
        }

        NotificationState {
            version: prev.version + 1,
            access,
            items,
        }
    }

    fn send_command(&mut self, cmd: NotificationCommand) {
        let listener = {
            let guard = self.handles.lock();
            guard.listener.clone()
        };
        let Some(listener) = listener else {
            return;
        };
        match cmd {
            NotificationCommand::RequestAccess => {
                if let Ok(op) = listener.RequestAccessAsync() {
                    let _ = op.join();
                }
            }
            NotificationCommand::Remove(id) => {
                let _ = listener.RemoveNotification(id);
            }
            NotificationCommand::ClearAll => {
                let _ = listener.ClearNotifications();
            }
        }
    }

    fn detach(&mut self) {
        // §6.2 #12: take handles out and drop lock BEFORE invoking `RemoveNotificationChanged`.
        let taken = {
            let mut guard = self.handles.lock();
            std::mem::take(&mut *guard)
        };
        if let (Some(listener), Some(tok)) = (taken.listener, taken.changed_token) {
            let _ = listener.RemoveNotificationChanged(tok);
        }
    }
}

/// Applies the C++ Buds rich-image eligibility + cap (`NotificationFeed.cpp:205-209`).
pub fn is_samsung_buds_notification(item: &NotificationItem) -> bool {
    let from_samsung =
        item.app_id.contains("SamsungSettings") || item.app_id.contains("GalaxyBuds");
    if !from_samsung {
        return false;
    }
    let words = format!("{} {}", item.title, item.body).to_lowercase();
    words.contains("buds") || words.contains("버즈")
}

pub struct NotificationWorkerDriver<B> {
    backend: B,
    cached: NotificationState,
}

impl<B: NotificationBackend> WorkerDriver<NotificationState, NotificationCommand>
    for NotificationWorkerDriver<B>
{
    fn start(
        &mut self,
        wake: Sender<BusCmd<NotificationCommand>>,
        _cancel: Arc<AtomicBool>,
    ) -> Option<NotificationState> {
        self.backend.attach(wake);
        let next = self.backend.read_state(&self.cached);
        self.cached = next.clone();
        Some(next)
    }

    fn handle(&mut self, cmd: BusCmd<NotificationCommand>) -> Option<NotificationState> {
        match cmd {
            BusCmd::User(c) => {
                self.backend.send_command(c);
                let next = self.backend.read_state(&self.cached);
                self.cached = next.clone();
                Some(next)
            }
            BusCmd::Refresh => {
                let next = self.backend.read_state(&self.cached);
                if next.access == self.cached.access && next.items == self.cached.items {
                    None
                } else {
                    self.cached = next.clone();
                    Some(next)
                }
            }
            BusCmd::Shutdown => None,
        }
    }

    fn stop(&mut self) {
        self.backend.detach();
    }
}

pub struct NotificationFeedService<B: NotificationBackend = WinRtNotificationBackend> {
    bus: ServiceBus<NotificationState, NotificationCommand, NotificationWorkerDriver<B>>,
}

impl NotificationFeedService<WinRtNotificationBackend> {
    pub fn new_winrt() -> Self {
        Self::with_backend(true, WinRtNotificationBackend::new)
    }
}

impl<B: NotificationBackend> NotificationFeedService<B> {
    pub fn with_backend(init_com: bool, factory: impl Fn() -> B + Send + Sync + 'static) -> Self {
        Self {
            bus: ServiceBus::new(
                "notification-feed",
                NotificationState::default(),
                init_com,
                move || NotificationWorkerDriver {
                    backend: factory(),
                    cached: NotificationState::default(),
                },
            ),
        }
    }

    pub fn subscribe(
        &self,
    ) -> Subscription<NotificationState, NotificationCommand, NotificationWorkerDriver<B>> {
        self.bus.subscribe()
    }

    /// A subscription whose new states also call `waker` (a window's loop asleep in its message wait).
    pub fn subscribe_with_wake(&self, waker: crate::Waker) -> Subscription<NotificationState, NotificationCommand, NotificationWorkerDriver<B>> {
        self.bus.subscribe_with_wake(Some(waker))
    }

    pub fn send(&self, cmd: NotificationCommand) -> bool {
        self.bus.send(cmd)
    }

    pub fn subscriber_count(&self) -> usize {
        self.bus.subscriber_count()
    }

    pub fn is_worker_running(&self) -> bool {
        self.bus.is_worker_running()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    struct FakeNotificationBackend {
        state: Arc<Mutex<Vec<NotificationItem>>>,
    }

    impl NotificationBackend for FakeNotificationBackend {
        fn attach(&mut self, _wake: Sender<BusCmd<NotificationCommand>>) {}

        fn read_state(&mut self, prev: &NotificationState) -> NotificationState {
            let mut items = self.state.lock().clone();
            items.sort_by(|a, b| b.created_ticks.cmp(&a.created_ticks));
            let mut rich = 0usize;
            for item in &mut items {
                if is_samsung_buds_notification(item) && rich < MAX_BUDS_RICH_ITEMS {
                    item.rich_buds = true;
                    rich += 1;
                } else {
                    item.rich_buds = false;
                }
            }
            NotificationState {
                version: prev.version + 1,
                access: NotificationAccess::Allowed,
                items,
            }
        }

        fn send_command(&mut self, cmd: NotificationCommand) {
            let mut guard = self.state.lock();
            match cmd {
                NotificationCommand::RequestAccess => {}
                NotificationCommand::Remove(id) => guard.retain(|i| i.id != id),
                NotificationCommand::ClearAll => guard.clear(),
            }
        }

        fn detach(&mut self) {
            assert!(
                self.state.try_lock().is_some(),
                "lock must be released before detach"
            );
        }
    }

    #[test]
    fn fake_feed_caps_buds_rich_items_removes_entries_and_stops_idle_worker() {
        let initial: Vec<NotificationItem> = (1..=8u32)
            .map(|id| NotificationItem {
                id,
                app_id: "Samsung.GalaxyBuds!App".into(),
                app_name: "Galaxy Buds".into(),
                title: "Galaxy Buds3 Pro".into(),
                body: "Connected".into(),
                created_ticks: i64::from(id) * 100,
                rich_buds: false,
            })
            .collect();
        let store = Arc::new(Mutex::new(initial));
        let store_c = Arc::clone(&store);
        let svc = NotificationFeedService::with_backend(false, move || FakeNotificationBackend {
            state: Arc::clone(&store_c),
        });

        let sub = svc.subscribe();
        let mut snap = None;
        for _ in 0..4 {
            if let Ok(s) = sub.receiver().recv_timeout(Duration::from_millis(500))
                && s.items.len() == 8
            {
                snap = Some(s);
                break;
            }
        }
        let snap = snap.expect("initial snapshot");
        assert_eq!(snap.items.len(), 8);
        assert_eq!(
            snap.items.iter().filter(|i| i.rich_buds).count(),
            MAX_BUDS_RICH_ITEMS
        );

        svc.send(NotificationCommand::Remove(8));
        let mut after_remove = None;
        for _ in 0..4 {
            if let Ok(s) = sub.receiver().recv_timeout(Duration::from_millis(500))
                && s.items.len() == 7
            {
                after_remove = Some(s);
                break;
            }
        }
        assert!(after_remove.is_some());

        drop(sub);
        assert!(!svc.is_worker_running());
    }

    #[test]
    #[ignore = "requires packaged app identity"]
    fn live_check_notification_access() {
        let svc = NotificationFeedService::new_winrt();
        let sub = svc.subscribe();
        let snap = sub
            .receiver()
            .recv_timeout(Duration::from_secs(2))
            .expect("snapshot");
        assert!(matches!(
            snap.access,
            NotificationAccess::Unavailable
                | NotificationAccess::Allowed
                | NotificationAccess::Denied
                | NotificationAccess::Unspecified
        ));
    }
}

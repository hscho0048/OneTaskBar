//! Singleton WinRT media session service with channel broadcast and lock-free event unbinding
//! (`native/src/system/MediaSession.cpp:274-641`, §6.2 #12).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{SystemTime, UNIX_EPOCH};

use crossbeam_channel::Sender;
use parking_lot::Mutex;
use windows::Foundation::TypedEventHandler;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as WinRtSession,
    GlobalSystemMediaTransportControlsSessionManager as WinRtManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
};
use windows::Media::MediaPlaybackAutoRepeatMode;

use crate::service::{BusCmd, ServiceBus, Subscription, WorkerDriver};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PlaybackRepeat {
    #[default]
    None = 0,
    Track = 1,
    List = 2,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaState {
    pub version: u64,
    pub active: bool,
    pub playing: bool,
    pub can_play: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_shuffle: bool,
    pub can_seek: bool,
    pub can_repeat: bool,
    pub shuffling: bool,
    pub repeat: PlaybackRepeat,
    pub duration: f64,
    pub position: f64,
    pub sampled_100ns: i64,
    pub title: String,
    pub artist: String,
    pub app_id: String,
    pub has_cover: bool,
    /// The track's cover, decoded once per track.
    pub cover: Option<crate::media_cover::CoverImage>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MediaCommand {
    PlayPause,
    Next,
    Previous,
    SeekSeconds(f64),
    ToggleShuffle,
    CycleRepeat,
}

pub trait MediaBackend: Send + 'static {
    fn attach(&mut self, wake: Sender<BusCmd<MediaCommand>>);
    fn read_state(&mut self, prev: &MediaState) -> MediaState;
    fn send_command(&mut self, cmd: MediaCommand, state: &MediaState);
    fn detach(&mut self);
}

struct WinRtSessionBinding {
    session: WinRtSession,
    media_token: Option<i64>,
    playback_token: Option<i64>,
    timeline_token: Option<i64>,
}

#[derive(Default)]
struct WinRtManagerBinding {
    manager: Option<WinRtManager>,
    current_changed_token: Option<i64>,
    session: Option<WinRtSessionBinding>,
}

/// Real `Windows.Media.Control` backend.
pub struct WinRtMediaBackend {
    handles: Arc<Mutex<WinRtManagerBinding>>,
    wake: Option<Sender<BusCmd<MediaCommand>>>,
    session_dirty: Arc<AtomicBool>,
    timeline_start_100ns: i64,
    cached_title: String,
    cached_artist: String,
    cached_app: String,
    cached_has_cover: bool,
    cached_cover: Option<crate::media_cover::CoverImage>,
}

impl WinRtMediaBackend {
    pub fn new() -> Self {
        Self {
            handles: Arc::new(Mutex::new(WinRtManagerBinding::default())),
            wake: None,
            session_dirty: Arc::new(AtomicBool::new(true)),
            timeline_start_100ns: 0,
            cached_title: String::new(),
            cached_artist: String::new(),
            cached_app: String::new(),
            cached_has_cover: false,
            cached_cover: None,
        }
    }

    fn refresh_media_properties(&mut self, session: &WinRtSession) {
        self.cached_app = session
            .SourceAppUserModelId()
            .map(|h| h.to_string_lossy())
            .unwrap_or_default();
        if let Ok(op) = session.TryGetMediaPropertiesAsync()
            && let Ok(props) = op.join()
        {
            let title = props.Title().map(|h| h.to_string_lossy()).unwrap_or_default();
            let artist = props.Artist().map(|h| h.to_string_lossy()).unwrap_or_default();
            let thumbnail = props.Thumbnail().ok();
            // The cover is read once per track (the properties come again with every timeline change).
            if title != self.cached_title || artist != self.cached_artist || self.cached_has_cover != thumbnail.is_some() {
                self.cached_cover = thumbnail.as_ref().and_then(crate::media_cover::read_cover);
            }
            self.cached_title = title;
            self.cached_artist = artist;
            self.cached_has_cover = thumbnail.is_some();
        } else {
            self.cached_has_cover = false;
            self.cached_cover = None;
        }
    }

    fn unbind_session_unlocked(binding: WinRtSessionBinding) {
        if let Some(tok) = binding.media_token {
            let _ = binding.session.RemoveMediaPropertiesChanged(tok);
        }
        if let Some(tok) = binding.playback_token {
            let _ = binding.session.RemovePlaybackInfoChanged(tok);
        }
        if let Some(tok) = binding.timeline_token {
            let _ = binding.session.RemoveTimelinePropertiesChanged(tok);
        }
    }

    fn rebind_session(&mut self) {
        // §6.2 #12: extract old session handles under lock, drop lock, THEN call WinRT `remove_*`.
        let (manager, old_session) = {
            let mut guard = self.handles.lock();
            (guard.manager.clone(), guard.session.take())
        };
        if let Some(old) = old_session {
            Self::unbind_session_unlocked(old);
        }

        let Some(manager) = manager else {
            return;
        };
        let Ok(session) = manager.GetCurrentSession() else {
            self.cached_title.clear();
            self.cached_artist.clear();
            self.cached_app.clear();
            self.cached_has_cover = false;
            self.timeline_start_100ns = 0;
            return;
        };

        self.refresh_media_properties(&session);

        let mut media_token = None;
        let mut playback_token = None;
        let mut timeline_token = None;

        if let Some(wake) = self.wake.as_ref() {
            let w1 = wake.clone();
            media_token = session
                .MediaPropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = w1.try_send(BusCmd::Refresh);
                    Ok(())
                }))
                .ok();
            let w2 = wake.clone();
            playback_token = session
                .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = w2.try_send(BusCmd::Refresh);
                    Ok(())
                }))
                .ok();
            let w3 = wake.clone();
            timeline_token = session
                .TimelinePropertiesChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = w3.try_send(BusCmd::Refresh);
                    Ok(())
                }))
                .ok();
        }

        let mut guard = self.handles.lock();
        guard.session = Some(WinRtSessionBinding {
            session,
            media_token,
            playback_token,
            timeline_token,
        });
    }
}

impl Default for WinRtMediaBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaBackend for WinRtMediaBackend {
    fn attach(&mut self, wake: Sender<BusCmd<MediaCommand>>) {
        self.wake = Some(wake.clone());
        let Ok(op) = WinRtManager::RequestAsync() else {
            return;
        };
        let Ok(manager) = op.join() else {
            return;
        };
        let w = wake;
        let dirty_flag = Arc::clone(&self.session_dirty);
        let token = manager
            .CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
                dirty_flag.store(true, std::sync::atomic::Ordering::Release);
                let _ = w.try_send(BusCmd::Refresh);
                Ok(())
            }))
            .ok();

        {
            let mut guard = self.handles.lock();
            guard.manager = Some(manager);
            guard.current_changed_token = token;
        }
        self.session_dirty.store(false, std::sync::atomic::Ordering::Release);
        self.rebind_session();
    }

    fn read_state(&mut self, prev: &MediaState) -> MediaState {
        // Only tear down & rebind handlers when `CurrentSessionChanged` flagged a session change!
        if self
            .session_dirty
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            self.rebind_session();
        }

        let session = {
            let guard = self.handles.lock();
            guard.session.as_ref().map(|b| b.session.clone())
        };
        if let Some(ref s) = session {
            self.refresh_media_properties(s);
        }

        let mut next = MediaState {
            version: prev.version + 1,
            title: self.cached_title.clone(),
            artist: self.cached_artist.clone(),
            app_id: self.cached_app.clone(),
            has_cover: self.cached_has_cover,
            cover: self.cached_cover.clone(),
            ..MediaState::default()
        };

        let Some(session) = session else {
            return if !prev.active && prev.title.is_empty() && prev.version > 0 {
                prev.clone()
            } else {
                next
            };
        };

        if let Ok(playback) = session.GetPlaybackInfo() {
            if let Ok(status) = playback.PlaybackStatus() {
                next.playing = status == PlaybackStatus::Playing;
                next.active =
                    status == PlaybackStatus::Playing || status == PlaybackStatus::Paused;
            }
            if let Ok(controls) = playback.Controls() {
                next.can_play = controls.IsPlayPauseToggleEnabled().unwrap_or(false);
                next.can_next = controls.IsNextEnabled().unwrap_or(false);
                next.can_previous = controls.IsPreviousEnabled().unwrap_or(false);
                next.can_shuffle = controls.IsShuffleEnabled().unwrap_or(false);
                next.can_repeat = controls.IsRepeatEnabled().unwrap_or(false);
                next.can_seek = controls.IsPlaybackPositionEnabled().unwrap_or(false);
            }
            if let Ok(shuf_ref) = playback.IsShuffleActive() {
                next.shuffling = shuf_ref.Value().unwrap_or(false);
            }
            if let Ok(rep_ref) = playback.AutoRepeatMode()
                && let Ok(mode) = rep_ref.Value()
            {
                next.repeat = match mode {
                    MediaPlaybackAutoRepeatMode::Track => PlaybackRepeat::Track,
                    MediaPlaybackAutoRepeatMode::List => PlaybackRepeat::List,
                    _ => PlaybackRepeat::None,
                };
            }
        }

        if let Ok(timeline) = session.GetTimelineProperties() {
            let start = timeline.StartTime().map(|t| t.Duration).unwrap_or(0);
            self.timeline_start_100ns = start;
            let end = timeline.EndTime().map(|t| t.Duration).unwrap_or(0);
            let pos = timeline.Position().map(|t| t.Duration).unwrap_or(0);
            next.duration = ((end - start) as f64 / 1e7).max(0.0);
            next.position = ((pos - start) as f64 / 1e7).max(0.0);
            let updated = timeline
                .LastUpdatedTime()
                .map(|t| t.UniversalTime)
                .unwrap_or(0);
            let now_ticks = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0i64, |d| (d.as_nanos() / 100) as i64 + 116_444_736_000_000_000);
            next.sampled_100ns =
                if updated > 0 && (now_ticks - updated).abs() < 864_000_000_000 {
                    updated
                } else {
                    now_ticks
                };
        }
        next.can_seek = next.can_seek && next.duration > 0.0;

        let same = prev.active == next.active
            && prev.playing == next.playing
            && prev.can_play == next.can_play
            && prev.can_next == next.can_next
            && prev.can_previous == next.can_previous
            && prev.can_shuffle == next.can_shuffle
            && prev.can_seek == next.can_seek
            && prev.can_repeat == next.can_repeat
            && prev.shuffling == next.shuffling
            && prev.repeat == next.repeat
            && (prev.duration - next.duration).abs() < f64::EPSILON
            && (prev.position - next.position).abs() < f64::EPSILON
            && prev.title == next.title
            && prev.artist == next.artist
            && prev.app_id == next.app_id
            && prev.has_cover == next.has_cover;

        if same && prev.version > 0 {
            prev.clone()
        } else {
            next
        }
    }

    fn send_command(&mut self, cmd: MediaCommand, state: &MediaState) {
        let session = {
            let guard = self.handles.lock();
            guard.session.as_ref().map(|b| b.session.clone())
        };
        let Some(session) = session else {
            return;
        };
        match cmd {
            MediaCommand::PlayPause => {
                if let Ok(op) = session.TryTogglePlayPauseAsync() {
                    let _ = op.join();
                }
            }
            MediaCommand::Next => {
                if let Ok(op) = session.TrySkipNextAsync() {
                    let _ = op.join();
                }
            }
            MediaCommand::Previous => {
                if let Ok(op) = session.TrySkipPreviousAsync() {
                    let _ = op.join();
                }
            }
            MediaCommand::SeekSeconds(sec) => {
                let target_100ns = compute_seek_position_100ns(self.timeline_start_100ns, sec);
                if let Ok(op) = session.TryChangePlaybackPositionAsync(target_100ns) {
                    let _ = op.join();
                }
            }
            MediaCommand::ToggleShuffle => {
                if let Ok(op) = session.TryChangeShuffleActiveAsync(!state.shuffling) {
                    let _ = op.join();
                }
            }
            MediaCommand::CycleRepeat => {
                let next_mode = match state.repeat {
                    PlaybackRepeat::None => MediaPlaybackAutoRepeatMode::List,
                    PlaybackRepeat::List => MediaPlaybackAutoRepeatMode::Track,
                    PlaybackRepeat::Track => MediaPlaybackAutoRepeatMode::None,
                };
                if let Ok(op) = session.TryChangeAutoRepeatModeAsync(next_mode) {
                    let _ = op.join();
                }
            }
        }
    }

    fn detach(&mut self) {
        // §6.2 #12: extract manager + session handles under lock, drop lock BEFORE calling `remove_*`.
        let extracted = {
            let mut guard = self.handles.lock();
            std::mem::take(&mut *guard)
        };
        if let Some(session) = extracted.session {
            Self::unbind_session_unlocked(session);
        }
        if let (Some(manager), Some(tok)) = (extracted.manager, extracted.current_changed_token) {
            let _ = manager.RemoveCurrentSessionChanged(tok);
        }
    }
}

#[inline]
pub fn compute_seek_position_100ns(start_100ns: i64, seconds: f64) -> i64 {
    let clamped = if seconds.is_finite() {
        seconds.max(0.0)
    } else {
        0.0
    };
    start_100ns.saturating_add((clamped * 1e7) as i64)
}

pub struct MediaWorkerDriver<B> {
    backend: B,
    cached: MediaState,
}

impl<B: MediaBackend> WorkerDriver<MediaState, MediaCommand> for MediaWorkerDriver<B> {
    fn start(&mut self, wake: Sender<BusCmd<MediaCommand>>, _cancel: Arc<AtomicBool>) -> Option<MediaState> {
        self.backend.attach(wake);
        let next = self.backend.read_state(&self.cached);
        self.cached = next.clone();
        Some(next)
    }

    fn handle(&mut self, cmd: BusCmd<MediaCommand>) -> Option<MediaState> {
        match cmd {
            BusCmd::User(c) => {
                self.backend.send_command(c, &self.cached);
                let next = self.backend.read_state(&self.cached);
                if next == self.cached {
                    None
                } else {
                    self.cached = next.clone();
                    Some(next)
                }
            }
            BusCmd::Refresh => {
                let next = self.backend.read_state(&self.cached);
                if next == self.cached {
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

/// Singleton-style MediaSession service with channel broadcast and zero idle threads.
pub struct MediaSessionService<B: MediaBackend = WinRtMediaBackend> {
    bus: ServiceBus<MediaState, MediaCommand, MediaWorkerDriver<B>>,
}

impl MediaSessionService<WinRtMediaBackend> {
    pub fn new_winrt() -> Self {
        Self::with_backend(true, WinRtMediaBackend::new)
    }
}

impl<B: MediaBackend> MediaSessionService<B> {
    pub fn with_backend(init_com: bool, factory: impl Fn() -> B + Send + Sync + 'static) -> Self {
        Self {
            bus: ServiceBus::new("media-session", MediaState::default(), init_com, move || {
                MediaWorkerDriver {
                    backend: factory(),
                    cached: MediaState::default(),
                }
            }),
        }
    }

    pub fn subscribe(&self) -> Subscription<MediaState, MediaCommand, MediaWorkerDriver<B>> {
        self.bus.subscribe()
    }

    /// A subscription whose new states also call `waker` (a window's loop asleep in its message wait).
    pub fn subscribe_with_wake(&self, waker: crate::Waker) -> Subscription<MediaState, MediaCommand, MediaWorkerDriver<B>> {
        self.bus.subscribe_with_wake(Some(waker))
    }

    pub fn send(&self, cmd: MediaCommand) -> bool {
        self.bus.send(cmd)
    }

    pub fn refresh(&self) -> bool {
        self.bus.request_refresh()
    }

    pub fn snapshot(&self) -> MediaState {
        self.bus.snapshot()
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;

    struct FakeMediaBackend {
        gate: Arc<Mutex<MediaState>>,
        detached: Arc<AtomicUsize>,
        commands: Arc<Mutex<Vec<MediaCommand>>>,
    }

    impl MediaBackend for FakeMediaBackend {
        fn attach(&mut self, _wake: Sender<BusCmd<MediaCommand>>) {}

        fn read_state(&mut self, prev: &MediaState) -> MediaState {
            let guard = self.gate.lock();
            if guard.title == prev.title && guard.playing == prev.playing && prev.version > 0 {
                prev.clone()
            } else {
                let mut next = guard.clone();
                next.version = prev.version + 1;
                next
            }
        }

        fn send_command(&mut self, cmd: MediaCommand, _state: &MediaState) {
            self.commands.lock().push(cmd);
            if cmd == MediaCommand::PlayPause {
                let mut guard = self.gate.lock();
                guard.playing = !guard.playing;
            }
        }

        fn detach(&mut self) {
            // §6.2 #12 contract: mutex must not be locked during WinRT token removal callback.
            assert!(
                self.gate.try_lock().is_some(),
                "lock must not be held during detach/remove_*"
            );
            self.detached.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn media_service_broadcasts_state_and_stops_worker_when_idle() {
        let state = Arc::new(Mutex::new(MediaState {
            active: true,
            playing: false,
            title: "Track One".into(),
            artist: "Artist".into(),
            ..MediaState::default()
        }));
        let detached = Arc::new(AtomicUsize::new(0));
        let commands = Arc::new(Mutex::new(Vec::new()));

        let state_c = Arc::clone(&state);
        let detached_c = Arc::clone(&detached);
        let commands_c = Arc::clone(&commands);
        let svc = MediaSessionService::with_backend(false, move || FakeMediaBackend {
            gate: Arc::clone(&state_c),
            detached: Arc::clone(&detached_c),
            commands: Arc::clone(&commands_c),
        });

        assert!(!svc.is_worker_running());
        let sub1 = svc.subscribe();
        let sub2 = svc.subscribe();
        assert!(svc.is_worker_running());

        svc.send(MediaCommand::PlayPause);
        let mut saw_playing = false;
        for _ in 0..4 {
            if let Ok(s) = sub2.receiver().recv_timeout(Duration::from_millis(500))
                && s.playing
                && s.title == "Track One"
            {
                saw_playing = true;
                break;
            }
        }
        assert!(saw_playing);
        assert_eq!(commands.lock().as_slice(), &[MediaCommand::PlayPause]);

        drop(sub1);
        assert!(svc.is_worker_running());
        drop(sub2);
        assert!(!svc.is_worker_running());
        assert_eq!(detached.load(Ordering::Relaxed), 1);

        assert_eq!(compute_seek_position_100ns(50_000_000, 12.5), 175_000_000);
    }

    #[test]
    #[ignore = "read-only live WinRT media session check"]
    fn live_read_media_session_readonly() {
        let svc = MediaSessionService::new_winrt();
        let sub = svc.subscribe();
        let initial = sub.receiver().recv_timeout(Duration::from_secs(3));
        assert!(initial.is_ok());
        drop(sub);
        assert!(!svc.is_worker_running());
    }
}

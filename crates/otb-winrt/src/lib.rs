//! Singleton WinRT services (MediaSession, NotificationFeed, Activation, Images, Radios, WallpaperPreset, Geolocator).

pub mod geolocator;
pub mod media_cover;
pub mod media_session;
pub mod notification_activation;
pub mod notification_feed;
pub mod notification_images;
pub mod radios;
pub mod service;
pub mod wallpaper_preset;

pub use geolocator::{FakeGeolocatorBackend, GeoPosition, GeolocatorBackend, GeolocatorError, WinRtGeolocatorBackend};
pub use media_session::{
    MediaBackend, MediaCommand, MediaSessionService, MediaState, PlaybackRepeat, WinRtMediaBackend,
};
pub use notification_activation::{MAX_TOAST_XML_BYTES, ToastPayload, parse_toast_payload};
pub use notification_feed::{
    MAX_BUDS_RICH_ITEMS, NotificationAccess, NotificationBackend, NotificationCommand,
    NotificationFeedService, NotificationItem, NotificationState, WinRtNotificationBackend,
    has_package_identity, is_samsung_buds_notification,
};
pub use notification_images::{
    ImageUriKind, ToastImageSource, ToastImages, apply_rounded_mask_bgra, classify_image_uri,
    find_toast_images, safe_within,
};
pub use radios::{RadioBackend, RadioCommand, RadioKind, RadioState, RadiosService, WinRtRadioBackend};
pub use service::{BusCmd, ComApartment, ServiceBus, Subscription, Waker, WorkerDriver};
pub use wallpaper_preset::{
    WallpaperBackend, WallpaperError, WinRtWallpaperBackend, apply_wallpaper_preset,
};

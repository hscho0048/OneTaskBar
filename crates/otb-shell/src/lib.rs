//! Shell windows, icon LRU, quick-xml package logo, Start/Switcher chord state, search walker,
//! Win32 locale/date formatting, and authenticated Admin Named Pipe IPC.

pub mod admin;
pub mod admin_pipe;
pub mod i18n;
pub mod icon_theme;
pub mod logon;
pub mod menu_entry;
pub mod outside;
pub mod recent;
pub mod maintenance;
pub mod icons;
pub mod package_logo;
pub mod search_impl;
pub mod start_key;
pub mod start_key_hook;

pub use admin_pipe::{
    AdminRequest, AdminResponse, DEFAULT_ADMIN_PIPE_NAME, MAX_PIPE_FRAME_BYTES,
    OwnedSecurityDescriptor, PipeAuthError, PipeClientPolicy, create_current_user_pipe_server,
    current_process_user_sid_string, decode_request_frame, process_identity_info,
    process_image_path, send_pipe_request, serve_one_on_persistent_pipe, verify_client_identity,
    verify_connected_client,
};
pub use icons::{
    DEFAULT_ICON_CACHE_CAP, DecodedIcon, FAILED_ICON_RETRY_TTL, IconCache, IconDecoder, IconKey, ShellIconDecoder,
    compute_decode_dimensions,
};
pub use package_logo::{
    MAX_MANIFEST_BYTES, extract_target_size, parse_app_square44_logo, resolve_unplated_logo_in_dir,
};
pub use search_impl::{Win32FileWalker, Win32WindowsIndex};
pub use start_key_hook::StartKeyHook;
pub use start_key::{KeyReaction, ModifierState, StartKeyCommand, StartKeyState};

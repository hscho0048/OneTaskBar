//! Layer 1 transactional crash recovery: atomic `WindowLease`, locale-independent shell window rules,
//! `--guard <pid>` coordinator, and out-of-process `MiniDumpWriteDump` capture.

pub mod lease;
pub mod minidump;
pub mod rules;
pub mod win32_sys;

pub use lease::{
    AppBarLeaseEntry, GuardLeaseRegistry, GuardSystem, LeaseKind, LeaseStore, RecoveryReport,
    WindowLeaseEntry, recover_leases, recover_stale_leases_on_startup,
};
pub use minidump::{MiniDumpKind, format_dump_filename, write_process_minidump};
pub use rules::{
    ShellWindowRole, WindowSignature, ZBID_ABOVELOCK_UX, ZBID_DESKTOP, classify_window,
    is_browser_executable,
};
pub use win32_sys::{
    DEFAULT_INSTANCE, EmergencyChordDetector, GuardCliOptions, Win32GuardSystem, parse_guard_cli, query_process_info,
    guard_ready_event_name, set_instance_name, valid_instance_name,
    spawn_emergency_chord_thread, wait_for_watched_process, watch_process_until_exit_or_crash,
};

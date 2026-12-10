//! Layer 1 transactional crash recovery: atomic `WindowLease`, locale-independent shell window rules,
//! `--guard <pid>` coordinator, and out-of-process `MiniDumpWriteDump` capture.

pub mod lease;
pub mod minidump;
pub mod rules;
pub mod win32_sys;

pub use lease::{
    AppBarLeaseEntry, GuardLeaseRegistry, GuardSystem, LeaseKind, LeaseStore, RecoveryReport,
    WindowLeaseEntry, recover_leases,
};
pub use minidump::{MiniDumpKind, format_dump_filename, write_process_minidump};
pub use rules::{ShellWindowRole, WindowSignature, classify_window, is_browser_executable};
pub use win32_sys::{
    EmergencyChordDetector, GuardCliOptions, Win32GuardSystem, parse_guard_cli,
    wait_for_watched_process,
};

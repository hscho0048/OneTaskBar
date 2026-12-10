//! Out-of-process crash-recovery guard (`OneTaskBarGuard.exe --guard <pid>` / `OneTaskBarNative.exe --guard <pid>`).

use std::time::{SystemTime, UNIX_EPOCH};

use otb_guard::{
    LeaseStore, MiniDumpKind, Win32GuardSystem, format_dump_filename, parse_guard_cli,
    recover_leases, wait_for_watched_process, write_process_minidump,
};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(opts) = parse_guard_cli(&args) else {
        eprintln!("Usage: OneTaskBarGuard --guard <pid> [--lease <path>] [--dump-dir <dir>]");
        std::process::exit(2);
    };

    let exit_code = wait_for_watched_process(opts.watched_pid);
    if let (Some(code), Some(dump_dir)) = (exit_code, opts.dump_dir.as_ref())
        && code != 0
    {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let dmp_path = dump_dir.join(format_dump_filename("OneTaskBarNative", opts.watched_pid, ts));
        if let Err(err) = write_process_minidump(opts.watched_pid, &dmp_path, MiniDumpKind::Normal) {
            tracing::warn!(pid = opts.watched_pid, error = %err, "minidump capture skipped");
        }
    }

    let lease_path = opts
        .lease_path
        .unwrap_or_else(|| otb_storage::native_data_folder().join("guard-lease.json"));
    let store = LeaseStore::new(lease_path);
    let mut sys = Win32GuardSystem;
    if let Err(err) = recover_leases(&store, &mut sys) {
        tracing::warn!(error = %err, "lease recovery failed");
    }
}

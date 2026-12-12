//! Out-of-process crash-recovery guard (`OneTaskBarGuard.exe --guard <pid>` / `OneTaskBarNative.exe --guard <pid>`).

use std::time::{SystemTime, UNIX_EPOCH};

use otb_guard::{
    LeaseStore, MiniDumpKind, Win32GuardSystem, format_dump_filename, parse_guard_cli,
    recover_leases, spawn_emergency_chord_thread, watch_process_until_exit_or_crash,
    write_process_minidump,
};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(opts) = parse_guard_cli(&args) else {
        eprintln!(
            "Usage: OneTaskBarGuard --guard <pid> [--lease <path>] [--dump-dir <dir>] [--crash-event <name>]"
        );
        std::process::exit(2);
    };

    if let Some(instance) = &opts.instance {
        otb_guard::set_instance_name(instance);
    }
    let crash_event = opts
        .crash_event
        .unwrap_or_else(|| format!("Local\\OneTaskBar.CrashDump.{}", opts.watched_pid));
    let dump_dir = opts.dump_dir.clone();

    // Escape hatch must be live BEFORE the app starts hiding the taskbar.
    match spawn_emergency_chord_thread(opts.watched_pid, opts.watched_start_100ns) {
        Ok(()) => signal_ready(opts.instance.as_deref().unwrap_or(otb_guard::DEFAULT_INSTANCE)),
        // Not ready: the app waiting for the event shows nothing.
        Err(err) => tracing::warn!(error = %err, "emergency chord thread not started"),
    }

    // Wait on BOTH watched process termination AND pre-exit crash signal so MiniDumpWriteDump
    // captures memory WHILE the watched process is still alive (never post-mortem on dead/reused PID!).
    let _exit_code =
        watch_process_until_exit_or_crash(opts.watched_pid, opts.watched_start_100ns, Some(&crash_event), |live_pid| {
            if let Some(ref dir) = dump_dir {
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let dmp_path = dir.join(format_dump_filename("OneTaskBarNative", live_pid, ts));
                if let Err(err) =
                    write_process_minidump(live_pid, &dmp_path, MiniDumpKind::Normal)
                {
                    tracing::warn!(pid = live_pid, error = %err, "minidump capture skipped");
                }
            }
        });

    let lease_path = opts
        .lease_path
        .unwrap_or_else(|| otb_storage::native_data_folder().join("guard-lease.json"));
    let store = LeaseStore::new(lease_path);
    let mut sys = Win32GuardSystem;
    if let Err(err) = recover_leases(&store, &mut sys) {
        tracing::warn!(error = %err, "lease recovery failed");
    }
}

/// Sets `<instance>.GuardReady` (made by the app before it started this guard), if it exists.
fn signal_ready(instance: &str) {
    use windows::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent};
    let name = windows::core::HSTRING::from(otb_guard::guard_ready_event_name(instance));
    // SAFETY: opens the app's event by name, sets it and closes the handle.
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, &name) {
            let _ = SetEvent(event);
            let _ = windows::Win32::Foundation::CloseHandle(event);
        }
    }
}

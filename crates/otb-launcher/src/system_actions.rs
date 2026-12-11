//! Lock, sleep, shut down and restart from the power menus (quick settings, Start), as C++: the documented requests,
//! shutting down and restarting with the shutdown privilege turned on and no force flag (apps with unsaved work still
//! ask). Off unless the real app turns it on (`allow`): tests, previews and any other entry only log the choice.

use std::sync::atomic::{AtomicBool, Ordering};

static ALLOWED: AtomicBool = AtomicBool::new(false);

/// The real app (the owner, not under an isolated data folder) lets the power menus act.
pub fn allow() {
    ALLOWED.store(true, Ordering::Relaxed);
}

/// A power menu's choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Lock,
    Sleep,
    ShutDown,
    Restart,
}

/// Carries out `action` (unless forbidden or under test).
pub fn run(action: PowerAction) {
    if cfg!(test) || !ALLOWED.load(Ordering::Relaxed) {
        tracing::info!(?action, "power action not carried out (not the real app)");
        return;
    }
    match action {
        PowerAction::Lock => {
            // SAFETY: the documented lock request.
            let _ = unsafe { windows::Win32::System::Shutdown::LockWorkStation() };
        }
        PowerAction::Sleep => {
            // SAFETY: the documented sleep request.
            let _ = unsafe { windows::Win32::System::Power::SetSuspendState(false, false, false) };
        }
        PowerAction::ShutDown | PowerAction::Restart => exit_windows(action == PowerAction::Restart),
    }
}

/// Shuts down (or restarts) Windows with the shutdown privilege turned on for this process.
fn exit_windows(restart: bool) {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID};
    use windows::Win32::Security::{AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY};
    use windows::Win32::System::Shutdown::{EWX_POWEROFF, EWX_REBOOT, EWX_SHUTDOWN, ExitWindowsEx, SHTDN_REASON_FLAG_PLANNED};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: this process's token, its shutdown privilege, then the documented exit request (no force flag).
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token).is_ok() {
            let mut luid = LUID::default();
            if LookupPrivilegeValueW(None, SE_SHUTDOWN_NAME, &mut luid).is_ok() {
                let privileges = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
                let _ = AdjustTokenPrivileges(token, false, Some(&privileges), 0, None, None);
            }
            let _ = CloseHandle(token);
        }
        let how = if restart { EWX_REBOOT } else { EWX_SHUTDOWN | EWX_POWEROFF };
        if let Err(e) = ExitWindowsEx(how, SHTDN_REASON_FLAG_PLANNED) {
            tracing::warn!(%e, restart, "Windows did not take the shutdown");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tests_never_carry_out_a_power_action() {
        // Would lock this PC were the guard missing.
        run(PowerAction::Lock);
    }
}

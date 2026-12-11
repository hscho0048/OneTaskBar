//! Work that must not happen inside this app's package (`shell/OutsideRun.cpp`): its registry writes would stay in the
//! package's private copy. Task Scheduler starts a plain copy of the program for it, and the copy answers through named
//! events.

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SetEvent, WaitForMultipleObjects};
use windows::core::HSTRING;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Failed,
    Cancelled,
    TimedOut,
}

const NAMES: [&str; 3] = ["ok", "fail", "cancel"];

fn event_name(token: &str, which: usize) -> HSTRING {
    HSTRING::from(format!("Local\\OneTaskBar.Native.Done.{token}.{}", NAMES[which]))
}

/// Runs `<this program> <arguments> --done <token>` outside the package and waits for its answer. Blocks: a worker's.
pub fn run(arguments: &str, seconds: u32) -> Outcome {
    let token = format!("{}.{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis()));
    // SAFETY: named events this call owns, closed before it returns.
    unsafe {
        let events: Vec<HANDLE> = (0..3).filter_map(|i| CreateEventW(None, true, false, &event_name(&token, i)).ok()).collect();
        let mut outcome = Outcome::Failed;
        // The consent window, if the copy asks for one, may come to the front.
        let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(windows::Win32::UI::WindowsAndMessaging::ASFW_ANY);
        if events.len() == 3 && crate::logon::run_once(&format!("{arguments} --done {token}")) {
            let wait = WaitForMultipleObjects(&events, false, seconds.saturating_mul(1000));
            outcome = match wait.0.wrapping_sub(WAIT_OBJECT_0.0) {
                0 => Outcome::Done,
                2 => Outcome::Cancelled,
                _ if wait == WAIT_TIMEOUT => Outcome::TimedOut,
                _ => Outcome::Failed,
            };
        }
        crate::logon::remove_once();
        for event in events {
            let _ = CloseHandle(event);
        }
        outcome
    }
}

/// In the copy: answers the caller named by `--done <token>` in `args`.
pub fn finish(args: &[String], outcome: Outcome) {
    let Some(token) = word(args, "--done") else { return };
    let which = match outcome {
        Outcome::Done => 0,
        Outcome::Cancelled => 2,
        _ => 1,
    };
    // SAFETY: opens and sets the caller's event, if it is still there.
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, &event_name(&token, which)) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
    }
}

/// The word after `name` in `args`.
pub fn word(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn words_follow_their_names() {
        let args: Vec<String> = ["x", "--desktop-menu", "on", "--done", "12.34"].iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(super::word(&args, "--done").as_deref(), Some("12.34"));
        assert_eq!(super::word(&args, "--desktop-menu").as_deref(), Some("on"));
        assert_eq!(super::word(&args, "--nothing"), None);
    }
}

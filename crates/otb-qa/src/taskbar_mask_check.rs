//! `otb-qa taskbar-mask-check`: whether Explorer's taskbar keeps its tray for UI Automation and for capture while it
//! is masked in place (layered, click-through, alpha 0) — the replace mode's "mask in place" choice (B).
//!
//! It changes the real taskbar for about a second, so it is guarded like the app: the original style and alpha go
//! into a guard lease first, the guard (isolated instance name) must report ready, the mask is always taken off at
//! the end, and if this process dies the guard puts the taskbar back. The taskbar must not be auto-hidden (turn
//! "Automatically hide the taskbar" off in Settings for the check, and back on after); it does not change that
//! setting itself.

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use otb_guard::{GuardLeaseRegistry, LeaseKind, LeaseStore, WindowLeaseEntry, guard_ready_event_name, query_process_info};
use otb_system::tray_pixels::FrameCapture;
use windows::Win32::Foundation::{CloseHandle, COLORREF, HWND, WAIT_OBJECT_0};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, TreeScope_Descendants, UIA_ButtonControlTypeId, UIA_ControlTypePropertyId,
};
use windows::Win32::UI::Shell::{ABM_GETSTATE, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GWL_EXSTYLE, GetLayeredWindowAttributes, GetWindowLongPtrW, GetWindowThreadProcessId, LAYERED_WINDOW_ATTRIBUTES_FLAGS,
    LWA_ALPHA, SetLayeredWindowAttributes, SetWindowLongPtrW, WS_EX_LAYERED, WS_EX_TRANSPARENT,
};
use windows::core::{HSTRING, w};

const INSTANCE: &str = "Local\\OneTaskBar.QA.MaskCheck";

/// Buttons under the taskbar, of them tray ones (`SystemTrayIcon`), and whether the root reports offscreen.
fn read_tray(automation: &IUIAutomation, taskbar: HWND) -> (i32, i32, bool) {
    // SAFETY: read-only UIA queries on a live window.
    unsafe {
        let Ok(root) = automation.ElementFromHandle(taskbar) else { return (0, 0, true) };
        let offscreen = root.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(true);
        let Ok(condition) = automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_ButtonControlTypeId.0)) else { return (0, 0, offscreen) };
        let Ok(all) = root.FindAll(TreeScope_Descendants, &condition) else { return (0, 0, offscreen) };
        let count = all.Length().unwrap_or(0);
        let tray = (0..count)
            .filter_map(|i| all.GetElement(i).ok())
            .filter(|e| e.CurrentAutomationId().map(|b| b.to_string()).unwrap_or_default() == "SystemTrayIcon")
            .count() as i32;
        (count, tray, offscreen)
    }
}

/// Distinct colours in a capture of the taskbar (a blank or failed capture has one or none).
fn capture_colours(capture: &mut FrameCapture, taskbar: HWND) -> usize {
    if !capture.read(taskbar) {
        return 0;
    }
    let mut colours: Vec<u32> = capture.frame.pixels.iter().map(|p| p & 0x00FF_FFFF).collect();
    colours.sort_unstable();
    colours.dedup();
    colours.len()
}

fn start_guard(lease: &PathBuf) -> Result<(), String> {
    let guard = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("OneTaskBarGuard.exe");
    let me = std::process::id();
    let start = query_process_info(me).map_or(0, |i| i.2);
    // SAFETY: an event made before the guard starts, waited on and closed here.
    unsafe {
        let ready = CreateEventW(None, true, false, &HSTRING::from(guard_ready_event_name(INSTANCE))).map_err(|e| e.to_string())?;
        let spawned = Command::new(&guard)
            .args(["--guard", &me.to_string(), "--watched-start", &start.to_string(), "--instance", INSTANCE, "--lease"])
            .arg(lease)
            .spawn();
        let ok = spawned.is_ok() && WaitForSingleObject(ready, 3000) == WAIT_OBJECT_0;
        let _ = CloseHandle(ready);
        if !ok {
            return Err(format!("guard not ready ({})", guard.display()));
        }
    }
    Ok(())
}

pub fn run(_args: &[String]) -> i32 {
    // SAFETY: plain lookups and the shell's taskbar state.
    let (taskbar, auto_hide) = unsafe {
        let Ok(taskbar) = FindWindowW(w!("Shell_TrayWnd"), None) else {
            println!("작업 표시줄(Shell_TrayWnd)을 찾지 못했습니다");
            return 1;
        };
        let mut data = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, ..Default::default() };
        let state = SHAppBarMessage(ABM_GETSTATE, &mut data) as u32;
        (taskbar, state & ABS_AUTOHIDE != 0)
    };
    if auto_hide {
        println!("작업 표시줄 자동 숨기기가 켜져 있어 측정할 수 없습니다.");
        println!("설정 > 개인 설정 > 작업 표시줄 > 작업 표시줄 동작에서 '작업 표시줄 자동 숨기기'를 잠시 끄고 다시 실행해 주세요.");
        println!("(이 도구는 그 설정을 바꾸지 않습니다. 진단이 끝나면 다시 켜 주세요.)");
        return 2;
    }
    // SAFETY: COM for UIA on this thread.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    // SAFETY: UIA client object, used read-only.
    let Ok(automation) = (unsafe { CoCreateInstance::<_, IUIAutomation>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }) else {
        println!("UIA를 만들지 못했습니다");
        return 1;
    };
    let mut capture = FrameCapture::default();
    let before = read_tray(&automation, taskbar);
    let colours_before = capture_colours(&mut capture, taskbar);
    println!("마스크 전: 버튼 {} (트레이 {}), 루트 offscreen={}, 캡처 색 {}", before.0, before.1, before.2, colours_before);

    // The original look, for the lease and for putting it back.
    // SAFETY: reads of the taskbar's style and layered attributes.
    let (ex_style, color, alpha, flags) = unsafe {
        let ex = GetWindowLongPtrW(taskbar, GWL_EXSTYLE);
        let (mut color, mut alpha, mut flags) = (COLORREF(0), 255u8, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
        if ex as u32 & WS_EX_LAYERED.0 != 0 {
            let _ = GetLayeredWindowAttributes(taskbar, Some(&mut color), Some(&mut alpha), Some(&mut flags));
        }
        (ex, color, alpha, flags)
    };
    let mut pid = 0u32;
    // SAFETY: the taskbar's owner process.
    unsafe { GetWindowThreadProcessId(taskbar, Some(&mut pid)) };
    let me = std::process::id();
    let lease = std::env::temp_dir().join("otb-taskbar-mask-check-lease.json");
    let registry = GuardLeaseRegistry {
        owner_pid: me,
        owner_start_time_100ns: query_process_info(me).map_or(0, |i| i.2),
        saved_taskbar_state: None,
        windows: vec![WindowLeaseEntry {
            kind: LeaseKind::Taskbar,
            hwnd: taskbar.0 as usize,
            pid,
            start_time_100ns: query_process_info(pid).map_or(0, |i| i.2),
            ex_style,
            style: None,
            color_ref: color.0,
            layered_flags: flags.0,
            alpha,
            dwm_border: None,
            dwm_corner: None,
        }],
        appbars: Vec::new(),
    };
    if LeaseStore::new(&lease).save_atomic(&registry).is_err() {
        println!("가드 리스를 쓰지 못해 작업 표시줄을 건드리지 않았습니다");
        return 1;
    }
    if let Err(error) = start_guard(&lease) {
        println!("가드가 준비되지 않아 작업 표시줄을 건드리지 않았습니다: {error}");
        return 1;
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    // SAFETY: the mask (layered + click-through, alpha 0), taken off below whatever the measurement gives.
    unsafe {
        SetWindowLongPtrW(taskbar, GWL_EXSTYLE, ex_style | (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize);
        let _ = SetLayeredWindowAttributes(taskbar, COLORREF(0), 0, LWA_ALPHA);
    }
    std::thread::sleep(Duration::from_secs(1).min(deadline.saturating_duration_since(Instant::now())));
    let masked = read_tray(&automation, taskbar);
    let colours_masked = capture_colours(&mut capture, taskbar);
    // SAFETY: back to exactly what was read before.
    unsafe {
        SetWindowLongPtrW(taskbar, GWL_EXSTYLE, ex_style);
        if ex_style as u32 & WS_EX_LAYERED.0 != 0 {
            let _ = SetLayeredWindowAttributes(taskbar, color, alpha, flags);
        }
    }
    println!("마스크 중: 버튼 {} (트레이 {}), 루트 offscreen={}, 캡처 색 {}", masked.0, masked.1, masked.2, colours_masked);
    let restored = read_tray(&automation, taskbar);
    println!("되돌린 뒤: 버튼 {} (트레이 {}), 루트 offscreen={}", restored.0, restored.1, restored.2);
    let _ = std::fs::remove_file(&lease);

    // Judged against the unmasked taskbar: the mask must change nothing the tray reader uses. (The root's own
    // IsOffscreen is not a criterion: some taskbars report it true while on screen; the reader handles that.)
    let keeps_tree = masked.0 > 0 && masked.1 > 0 && masked.0 == before.0 && masked.1 == before.1 && masked.2 == before.2;
    let keeps_capture = colours_masked > 8 && colours_before > 8;
    println!("UIA 트리 유지: {}", if keeps_tree { "예" } else { "아니오" });
    println!("캡처 유지: {}", if keeps_capture { "예" } else { "아니오" });
    println!("판정: {}", if keeps_tree && keeps_capture { "(B) 제자리 마스크 가능" } else { "(A) C++ 방식(자동 숨김 + Reveal)" });
    0
}

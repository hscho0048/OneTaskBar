//! Real-device check of the crash guard (`otb-qa guard-verify`).
//!
//! Part A (automatic, own window): changes DWM border/corner, layered/transparent bits, `WS_THICKFRAME` and the
//! mask props, then calls the guard's `restore_window` and reads everything back (PASS/FAIL).
//! Part B (manual, foreign window): starts a second process with a window, recolours its border, writes a lease and
//! starts `OneTaskBarGuard`. Kill this process (Ctrl+Shift+Tab+1 or Task Manager): the guard must put the border back.

use std::ffi::c_void;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use otb_guard::{
    GuardLeaseRegistry, GuardSystem, LeaseKind, LeaseStore, Win32GuardSystem, WindowLeaseEntry, query_process_info,
};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmGetWindowAttribute, DwmSetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowW,
    GWL_EXSTYLE, GWL_STYLE, GetMessageW, GetPropW, GetWindowLongPtrW, GetWindowThreadProcessId, LWA_ALPHA, MSG,
    PostQuitMessage, RegisterClassW, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetLayeredWindowAttributes,
    SetPropW, SetWindowLongPtrW, SetWindowPos, ShowWindow, SW_SHOW, TranslateMessage, WM_DESTROY, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_TRANSPARENT, WS_OVERLAPPEDWINDOW, WS_THICKFRAME, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

const CORNER: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(33);
const BORDER: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(34);
const CORNER_DO_NOT_ROUND: i32 = 1;
const RED: u32 = 0x0000_00FF;

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        // SAFETY: ends this process's message loop.
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    // SAFETY: default handling.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn create_window(title: PCWSTR) -> Option<HWND> {
    // SAFETY: registers a class and creates one top-level window on this thread.
    unsafe {
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(proc),
            lpszClassName: w!("OtbGuardTarget"),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(6isize as *mut c_void), // COLOR_WINDOW + 1
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            Default::default(),
            w!("OtbGuardTarget"),
            title,
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            520,
            240,
            None,
            None,
            None,
            None,
        )
        .ok()?;
        let _ = ShowWindow(hwnd, SW_SHOW);
        Some(hwnd)
    }
}

/// `None` when DWM refuses to report the attribute (the border colour is write-only on some builds).
fn dwm_read(hwnd: HWND, attr: DWMWINDOWATTRIBUTE) -> Option<i32> {
    let mut value = 0i32;
    // SAFETY: reads a 4-byte attribute into a local.
    unsafe { DwmGetWindowAttribute(hwnd, attr, (&raw mut value).cast(), 4) }.ok().map(|()| value)
}

fn dwm_get(hwnd: HWND, attr: DWMWINDOWATTRIBUTE) -> i32 {
    dwm_read(hwnd, attr).unwrap_or(0)
}

fn dwm_set(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, value: i32) {
    // SAFETY: writes a 4-byte attribute from a local.
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, attr, (&raw const value).cast(), 4);
    }
}

fn entry(kind: LeaseKind, hwnd: HWND, pid: u32, start: u64) -> WindowLeaseEntry {
    WindowLeaseEntry {
        kind,
        hwnd: hwnd.0 as usize,
        pid,
        start_time_100ns: start,
        ex_style: 0,
        style: None,
        color_ref: 0,
        layered_flags: 0,
        alpha: 255,
        dwm_border: None,
        dwm_corner: None,
    }
}

fn check(name: &str, ok: bool, failed: &mut u32) {
    println!("  {} {name}", if ok { "PASS" } else { "FAIL" });
    if !ok {
        *failed += 1;
    }
}

/// Part A. Returns the number of failed checks.
fn automatic() -> u32 {
    println!("[A] 자동 검사: 자기 창에서 restore_window 결과를 읽어 확인");
    let mut failed = 0;
    let Some(hwnd) = create_window(w!("OTB guard self-test")) else {
        println!("  FAIL 창을 만들지 못했습니다");
        return 1;
    };
    let pid = std::process::id();
    let start = query_process_info(pid).map_or(0, |i| i.2);
    let base_border = dwm_get(hwnd, BORDER);
    let base_corner = dwm_get(hwnd, CORNER);
    // SAFETY: style reads/writes on our own window.
    let (base_ex, base_style) = unsafe { (GetWindowLongPtrW(hwnd, GWL_EXSTYLE), GetWindowLongPtrW(hwnd, GWL_STYLE)) };

    // Modify like the app would.
    dwm_set(hwnd, BORDER, RED as i32);
    dwm_set(hwnd, CORNER, CORNER_DO_NOT_ROUND);
    // SAFETY: modifies our own window's styles and props.
    unsafe {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, base_ex | (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize);
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 120, LWA_ALPHA);
        SetWindowLongPtrW(hwnd, GWL_STYLE, base_style & !(WS_THICKFRAME.0 as isize));
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED);
        let _ = SetPropW(hwnd, w!("OneTaskBar.TaskbarMask.v1"), Some(windows::Win32::Foundation::HANDLE(std::ptr::dangling_mut::<c_void>())));
        let _ = SetPropW(hwnd, w!("OneTaskBar.TaskbarMaskColor.v1"), Some(windows::Win32::Foundation::HANDLE(std::ptr::dangling_mut::<c_void>().wrapping_add(1))));
    }
    let border_readable = dwm_read(hwnd, BORDER).is_some();
    if border_readable {
        check("수정이 실제로 적용됨(테두리 빨강)", dwm_get(hwnd, BORDER) == RED as i32, &mut failed);
    } else {
        println!("  SKIP 테두리 색은 DWM이 읽기를 지원하지 않음 -> 원복은 [B]의 눈으로 확인");
    }
    check("수정이 실제로 적용됨(모서리 각짐)", dwm_get(hwnd, CORNER) == CORNER_DO_NOT_ROUND, &mut failed);

    let mut sys = Win32GuardSystem;
    let mut dwm = entry(LeaseKind::RoundedCorner, hwnd, pid, start);
    dwm.dwm_border = Some(base_border);
    dwm.dwm_corner = Some(base_corner);
    check("restore_window(RoundedCorner) 성공", sys.restore_window(&dwm), &mut failed);
    if border_readable {
        check("DWM 테두리 색 원복", dwm_get(hwnd, BORDER) == base_border, &mut failed);
    }
    check("DWM 모서리 설정 원복", dwm_get(hwnd, CORNER) == base_corner, &mut failed);

    let mut shell = entry(LeaseKind::Taskbar, hwnd, pid, start);
    shell.ex_style = base_ex;
    shell.style = Some(base_style);
    check("restore_window(Taskbar) 성공", sys.restore_window(&shell), &mut failed);
    // SAFETY: reads back our own window.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let managed = (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) as isize;
        check("LAYERED/TRANSPARENT 비트 원복", ex & managed == base_ex & managed, &mut failed);
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        check("WS_THICKFRAME 원복", style & WS_THICKFRAME.0 as isize == base_style & WS_THICKFRAME.0 as isize, &mut failed);
        check("마스크 prop 제거", GetPropW(hwnd, w!("OneTaskBar.TaskbarMask.v1")).0.is_null()
            && GetPropW(hwnd, w!("OneTaskBar.TaskbarMaskColor.v1")).0.is_null(), &mut failed);
    }
    // SAFETY: destroys our own test window so the manual part finds only the target's.
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
    }
    failed
}

fn target_process() -> i32 {
    let Some(_hwnd) = create_window(w!("OTB guard target - 테두리가 빨갛다가 돌아오면 성공")) else {
        return 1;
    };
    let mut msg = MSG::default();
    // SAFETY: standard message loop.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    0
}

fn manual() -> i32 {
    println!("[B] 수동 검사: 다른 프로세스 창 + 가드 프로세스");
    let exe = std::env::current_exe().unwrap_or_default();
    let guard = exe.with_file_name("OneTaskBarGuard.exe");
    if !guard.exists() {
        println!("  가드 실행 파일이 없습니다. 먼저 실행: cargo build -p otb-guard-bin");
        return 1;
    }
    let Ok(mut child) = Command::new(&exe).args(["guard-verify", "target"]).spawn() else {
        println!("  대상 프로세스를 시작하지 못했습니다");
        return 1;
    };
    let until = Instant::now() + Duration::from_secs(5);
    let hwnd = loop {
        // SAFETY: plain window lookup.
        if let Ok(h) = unsafe { FindWindowW(w!("OtbGuardTarget"), None) }
            && !h.0.is_null()
            && is_foreign(h)
        {
            break h;
        }
        if Instant::now() > until {
            println!("  대상 창을 찾지 못했습니다");
            let _ = child.kill();
            return 1;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let mut pid = 0u32;
    // SAFETY: reads the window's owner pid.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    let start = query_process_info(pid).map_or(0, |i| i.2);
    let (base_border, base_corner) = (dwm_get(hwnd, BORDER), dwm_get(hwnd, CORNER));
    dwm_set(hwnd, BORDER, RED as i32);
    dwm_set(hwnd, CORNER, CORNER_DO_NOT_ROUND);

    let me = std::process::id();
    let my_start = query_process_info(me).map_or(0, |i| i.2);
    let mut e = entry(LeaseKind::RoundedCorner, hwnd, pid, start);
    e.dwm_border = Some(base_border);
    e.dwm_corner = Some(base_corner);
    let lease: PathBuf = std::env::temp_dir().join("otb-guard-verify-lease.json");
    let registry = GuardLeaseRegistry {
        owner_pid: me,
        owner_start_time_100ns: my_start,
        saved_taskbar_state: None,
        windows: vec![e],
        appbars: Vec::new(),
    };
    if LeaseStore::new(&lease).save_atomic(&registry).is_err() {
        println!("  lease 파일을 쓰지 못했습니다");
        return 1;
    }
    let spawned = Command::new(&guard)
        .args(["--guard", &me.to_string(), "--watched-start", &my_start.to_string(), "--lease"])
        .arg(&lease)
        .spawn();
    if spawned.is_err() {
        println!("  가드를 시작하지 못했습니다");
        return 1;
    }
    println!("  새 창 'OTB guard target'의 테두리가 빨갛고 모서리가 각져 있어야 합니다.");
    println!("  이제 이 프로세스(otb-qa, PID {me})를 종료하세요:");
    println!("    - Ctrl+Shift+Tab+1 (비상 종료 키), 또는 작업 관리자에서 otb-qa 종료");
    println!("  몇 초 안에 그 창의 테두리/모서리가 기본값으로 돌아오면 성공입니다.");
    println!("  (실제 OneTaskBar 앱이 실행 중이면 가드는 복구를 건너뜁니다. 먼저 종료하세요.)");
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}

fn is_foreign(hwnd: HWND) -> bool {
    let mut pid = 0u32;
    // SAFETY: reads the window's owner pid.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid != std::process::id()
}

/// Spawns the manual scenario as a victim, kills it, and checks that the guard restored the target's corners.
fn auto_kill() -> i32 {
    println!("[B] 자동 종료 검사: victim 프로세스를 강제 종료하고 가드가 창을 되돌리는지 확인");
    let Ok(mut victim) = Command::new(std::env::current_exe().unwrap_or_default()).args(["guard-verify", "victim"]).spawn()
    else {
        println!("  FAIL victim을 시작하지 못했습니다");
        return 1;
    };
    let wait_for = |want: i32, secs: u64| {
        let until = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < until {
            // SAFETY: plain window lookup.
            if let Ok(h) = unsafe { FindWindowW(w!("OtbGuardTarget"), None) }
                && !h.0.is_null()
                && is_foreign(h)
                && dwm_read(h, CORNER) == Some(want)
            {
                return Some(h);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        None
    };
    let Some(target) = wait_for(CORNER_DO_NOT_ROUND, 10) else {
        println!("  FAIL 대상 창이 수정된 상태가 되지 않았습니다(victim/가드 시작 실패)");
        let _ = victim.kill();
        return 1;
    };
    println!("  대상 창 수정됨. victim 강제 종료...");
    let _ = victim.kill();
    let _ = victim.wait();
    let restored = wait_for(0, 10).is_some();
    println!("  {} 가드가 victim 종료 후 모서리 설정을 원복", if restored { "PASS" } else { "FAIL" });
    // SAFETY: closes the target window of the scenario.
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(target),
            windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
            WPARAM(0),
            LPARAM(0),
        );
    }
    i32::from(!restored)
}

pub fn run(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("target") => return target_process(),
        Some("victim") => return manual(),
        _ => {}
    }
    let failed = automatic();
    println!("[A] 결과: {}", if failed == 0 { "모두 통과".to_owned() } else { format!("{failed}개 실패") });
    if args.iter().any(|a| a == "--auto-only") {
        return i32::from(failed != 0);
    }
    if args.iter().any(|a| a == "--auto-kill") {
        return if failed == 0 { auto_kill() } else { 1 };
    }
    if failed != 0 {
        println!("자동 검사가 실패해서 수동 검사는 하지 않습니다.");
        return 1;
    }
    manual()
}

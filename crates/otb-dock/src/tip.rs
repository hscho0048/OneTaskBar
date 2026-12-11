//! The name of a resting app that has no windows (`Dock::ShowTip`): the system tooltip, tracked by hand, 400 ms after
//! the pointer settles on the app, above the pointer (below it on a top dock). Running apps get previews instead.
//! The text is the app's own name (data, not translated).

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    ICC_WIN95_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, TTTOOLINFOW, TOOLTIPS_CLASSW, TTF_ABSOLUTE, TTF_TRACK, TTM_ADDTOOLW,
    TTM_TRACKACTIVATE, TTM_TRACKPOSITION, TTM_UPDATETIPTEXTW, TTS_ALWAYSTIP, TTS_NOPREFIX,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, GetWindowRect, SendMessageW, WINDOW_STYLE, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP};
use windows::core::PWSTR;

pub const DELAY: std::time::Duration = std::time::Duration::from_millis(400);

/// The tooltip window, made on first use and destroyed with the dock.
pub struct Tip {
    window: HWND,
    owner: HWND,
    /// The text the tooltip points at; it must live while shown.
    text: Vec<u16>,
    shown: bool,
}

impl Tip {
    pub fn new(owner: HWND) -> Option<Self> {
        let controls = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_WIN95_CLASSES };
        // SAFETY: registers the common controls, then makes an owned tooltip window and its one tracked tool.
        unsafe {
            let _ = InitCommonControlsEx(&controls);
            let window = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TRANSPARENT,
                TOOLTIPS_CLASSW,
                None,
                WS_POPUP | WINDOW_STYLE(TTS_NOPREFIX | TTS_ALWAYSTIP),
                0,
                0,
                0,
                0,
                Some(owner),
                None,
                GetModuleHandleW(None).ok().map(Into::into),
                None,
            )
            .ok()?;
            let mut tip = Self { window, owner, text: vec![0], shown: false };
            let tool = tip.tool();
            SendMessageW(window, TTM_ADDTOOLW, None, Some(LPARAM(&tool as *const TTTOOLINFOW as isize)));
            Some(tip)
        }
    }

    fn tool(&mut self) -> TTTOOLINFOW {
        TTTOOLINFOW {
            cbSize: size_of::<TTTOOLINFOW>() as u32,
            uFlags: TTF_TRACK | TTF_ABSOLUTE,
            hwnd: self.owner,
            lpszText: PWSTR(self.text.as_mut_ptr()),
            ..Default::default()
        }
    }

    /// Shows `name` centred on `pointer`, above it (8 apart) or, on a top dock, 20 below.
    pub fn show(&mut self, name: &str, pointer: POINT, below: bool) {
        self.text = name.encode_utf16().chain(std::iter::once(0)).collect();
        let tool = self.tool();
        let lparam = Some(LPARAM(&tool as *const TTTOOLINFOW as isize));
        let mut size = RECT::default();
        // SAFETY: messages to this object's own tooltip; `tool` and `self.text` outlive the calls.
        unsafe {
            SendMessageW(self.window, TTM_UPDATETIPTEXTW, None, lparam);
            SendMessageW(self.window, TTM_TRACKACTIVATE, Some(WPARAM(1)), lparam);
            let _ = GetWindowRect(self.window, &mut size);
            let x = pointer.x - (size.right - size.left) / 2;
            let y = if below { pointer.y + 20 } else { pointer.y - (size.bottom - size.top) - 8 };
            let at = ((x as u32 & 0xFFFF) | ((y as u32 & 0xFFFF) << 16)) as isize;
            SendMessageW(self.window, TTM_TRACKPOSITION, None, Some(LPARAM(at)));
        }
        self.shown = true;
    }

    pub fn shown(&self) -> bool {
        self.shown
    }

    pub fn hide(&mut self) {
        if !std::mem::take(&mut self.shown) {
            return;
        }
        let tool = self.tool();
        // SAFETY: deactivates this object's own tooltip.
        unsafe { SendMessageW(self.window, TTM_TRACKACTIVATE, Some(WPARAM(0)), Some(LPARAM(&tool as *const TTTOOLINFOW as isize))) };
    }
}

impl Drop for Tip {
    fn drop(&mut self) {
        // SAFETY: destroys the window made in `new`.
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

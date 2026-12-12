//! The power page's choices (`native/src/system/PowerMode.cpp`, C# Native.PerformanceModes / PowerPlans): the three
//! Windows performance modes (the overlay scheme Settings > Power shows) and the power plans with the active one.
//! The overlay functions are undocumented and looked up at run time, as C++ does, so a Windows without them only
//! loses the modes.

use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Power::{ACCESS_SCHEME, PowerEnumerate, PowerGetActiveScheme, PowerReadFriendlyName, PowerSetActiveScheme};
use windows::core::{GUID, s, w};

/// "Best power efficiency".
pub const EFFICIENT: GUID = GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a);
/// "Best performance".
pub const PERFORMANCE: GUID = GUID::from_u128(0xded574b5_45a0_4f42_8737_46345c09c238);

/// A mode or a plan: its id, its name, and whether it is the active one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerChoice {
    pub id: GUID,
    pub name: String,
    pub current: bool,
}

type GetOverlay = unsafe extern "system" fn(*mut GUID) -> u32;
type SetOverlay = unsafe extern "system" fn(GUID) -> u32;

/// `powrprof.dll`'s overlay functions: (effective, actual, set).
fn overlay() -> (Option<GetOverlay>, Option<GetOverlay>, Option<SetOverlay>) {
    // SAFETY: powrprof stays loaded for the process (as C++); each export, when present, has the signature Windows'
    // own callers use.
    unsafe {
        let Ok(module) = LoadLibraryW(w!("powrprof.dll")) else { return (None, None, None) };
        let effective = GetProcAddress(module, s!("PowerGetEffectiveOverlayScheme")).map(|f| std::mem::transmute::<_, GetOverlay>(f));
        let actual = GetProcAddress(module, s!("PowerGetActualOverlayScheme")).map(|f| std::mem::transmute::<_, GetOverlay>(f));
        let set = GetProcAddress(module, s!("PowerSetActiveOverlayScheme")).map(|f| std::mem::transmute::<_, SetOverlay>(f));
        (effective, actual, set)
    }
}

/// 최고 전력 효율, 균형 조정 (the null overlay), 최고 성능.
pub fn modes() -> [(GUID, &'static str); 3] {
    [(EFFICIENT, "최고 전력 효율"), (GUID::zeroed(), "균형 조정"), (PERFORMANCE, "최고 성능")]
}

/// The chosen overlay (else the effective one); `None` when this Windows has no performance modes.
pub fn read_mode() -> Option<GUID> {
    let (effective, actual, _) = overlay();
    let read = |f: Option<GetOverlay>| {
        let mut id = GUID::zeroed();
        // SAFETY: the function writes one GUID.
        f.filter(|f| unsafe { f(&mut id) } == ERROR_SUCCESS.0).map(|_| id)
    };
    read(actual).or_else(|| read(effective))
}

/// Sets the mode; true when Windows reads it back.
pub fn set_mode(mode: GUID) -> bool {
    let (_, _, set) = overlay();
    // SAFETY: the function takes the GUID by value.
    set.is_some_and(|f| unsafe { f(mode) } == ERROR_SUCCESS.0) && read_mode() == Some(mode)
}

/// The power plans, the active one marked.
pub fn plans() -> Vec<PowerChoice> {
    let mut result = Vec::new();
    // SAFETY: the active scheme is freed with LocalFree; each plan's id and name are read into sized buffers.
    unsafe {
        let mut active: *mut GUID = std::ptr::null_mut();
        let current = if PowerGetActiveScheme(None, &mut active) == ERROR_SUCCESS && !active.is_null() {
            let id = *active;
            let _ = LocalFree(Some(HLOCAL(active.cast())));
            Some(id)
        } else {
            None
        };
        for index in 0..64 {
            let mut id = GUID::zeroed();
            let mut size = size_of::<GUID>() as u32;
            if PowerEnumerate(None, None, None, ACCESS_SCHEME, index, Some((&mut id as *mut GUID).cast()), &mut size) != ERROR_SUCCESS {
                break;
            }
            let mut name = [0u16; 512];
            let mut bytes = (name.len() * 2) as u32;
            let _ = PowerReadFriendlyName(None, Some(&id), None, None, Some(name.as_mut_ptr().cast()), &mut bytes);
            let length = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            result.push(PowerChoice { id, name: String::from_utf16_lossy(&name[..length]), current: current == Some(id) });
        }
    }
    result
}

/// Makes the plan active.
pub fn set_plan(plan: GUID) -> bool {
    // SAFETY: the GUID outlives the call.
    unsafe { PowerSetActiveScheme(None, Some(&plan)) == ERROR_SUCCESS }
}

type Wake = Box<dyn Fn() + Send + Sync>;
type RegisterMode = unsafe extern "system" fn(u32, windows::Win32::System::Power::EFFECTIVE_POWER_MODE_CALLBACK, *const core::ffi::c_void, *mut *mut core::ffi::c_void) -> windows::core::HRESULT;
type UnregisterMode = unsafe extern "system" fn(*const core::ffi::c_void) -> windows::core::HRESULT;

/// Calls `wake` when the power source, the battery's charge, the active plan or the effective performance mode
/// changes; unregisters on drop. Its callbacks run on Windows' threads, so `wake` should only post a message.
pub struct PowerWatch {
    settings: Vec<windows::Win32::System::Power::HPOWERNOTIFY>,
    /// The effective mode's registration and its unregister function.
    mode: Option<(*mut core::ffi::c_void, UnregisterMode)>,
    /// The callbacks' context; freed after every registration has ended.
    wake: Box<Wake>,
    params: Box<windows::Win32::System::Power::DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS>,
}

impl PowerWatch {
    /// False when the effective mode cannot be watched (before Windows 10 1809): the caller reads again on a timer.
    pub fn watches_mode(&self) -> bool {
        self.mode.is_some()
    }
}

unsafe extern "system" fn setting_changed(context: *const core::ffi::c_void, _kind: u32, _setting: *const core::ffi::c_void) -> u32 {
    // SAFETY: the context is the watch's boxed wake, alive until every registration has ended.
    unsafe { (*(context as *const Wake))() };
    0
}

unsafe extern "system" fn mode_changed(_mode: windows::Win32::System::Power::EFFECTIVE_POWER_MODE, context: *const core::ffi::c_void) {
    // SAFETY: as above.
    unsafe { (*(context as *const Wake))() };
}

/// Starts watching (see [`PowerWatch`]).
pub fn watch(wake: impl Fn() + Send + Sync + 'static) -> PowerWatch {
    use windows::Win32::System::Power::{DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, PowerSettingRegisterNotification};
    use windows::Win32::System::SystemServices::{GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING, GUID_POWERSCHEME_PERSONALITY};
    use windows::Win32::UI::WindowsAndMessaging::DEVICE_NOTIFY_CALLBACK;
    let wake: Box<Wake> = Box::new(Box::new(wake));
    let context = (&*wake as *const Wake).cast::<core::ffi::c_void>();
    let mut params = Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS { Callback: Some(setting_changed), Context: context.cast_mut() });
    let mut settings = Vec::new();
    for setting in [GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING, GUID_POWERSCHEME_PERSONALITY] {
        let mut handle: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: the parameters and the context outlive the registration (unregistered in drop before they go).
        let code = unsafe { PowerSettingRegisterNotification(&setting, DEVICE_NOTIFY_CALLBACK, windows::Win32::Foundation::HANDLE((&mut *params as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS).cast()), &mut handle) };
        if code == ERROR_SUCCESS {
            settings.push(HPOWERNOTIFY(handle as isize));
        }
    }
    // SAFETY: both exports, when present, have the documented signatures; the context outlives the registration.
    let mode = unsafe {
        LoadLibraryW(w!("powrprof.dll")).ok().and_then(|module| {
            let register = GetProcAddress(module, s!("PowerRegisterForEffectivePowerModeNotifications")).map(|f| std::mem::transmute::<_, RegisterMode>(f))?;
            let unregister = GetProcAddress(module, s!("PowerUnregisterFromEffectivePowerModeNotifications")).map(|f| std::mem::transmute::<_, UnregisterMode>(f))?;
            let mut handle: *mut core::ffi::c_void = std::ptr::null_mut();
            register(windows::Win32::System::Power::EFFECTIVE_POWER_MODE_V2, Some(mode_changed), context, &mut handle).is_ok().then_some((handle, unregister))
        })
    };
    PowerWatch { settings, mode, wake, params }
}

impl Drop for PowerWatch {
    fn drop(&mut self) {
        use windows::Win32::System::Power::PowerSettingUnregisterNotification;
        // SAFETY: ends every registration made in `watch`; Windows waits for running callbacks, so the context is
        // freed only after.
        unsafe {
            for handle in self.settings.drain(..) {
                let _ = PowerSettingUnregisterNotification(handle);
            }
            if let Some((handle, unregister)) = self.mode.take() {
                let _ = unregister(handle);
            }
        }
        let _ = (&self.wake, &self.params);
    }
}

/// The panel brightness Windows reports at each change of it (`GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS`), without
/// asking the display: `report` runs on Windows' thread with the new level. Unregisters on drop.
pub struct BrightnessWatch {
    handle: Option<windows::Win32::System::Power::HPOWERNOTIFY>,
    report: Box<Box<dyn Fn(u32) + Send + Sync>>,
    params: Box<windows::Win32::System::Power::DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS>,
}

unsafe extern "system" fn brightness_changed(context: *const core::ffi::c_void, _kind: u32, setting: *const core::ffi::c_void) -> u32 {
    use windows::Win32::System::Power::POWERBROADCAST_SETTING;
    if setting.is_null() {
        return 0;
    }
    // SAFETY: Windows passes the setting's block; its length is checked before the DWORD is read; the context is the
    // watch's boxed callback, alive until the registration ends.
    unsafe {
        let block = &*(setting as *const POWERBROADCAST_SETTING);
        if block.DataLength as usize >= size_of::<u32>() {
            let level = std::ptr::read_unaligned(block.Data.as_ptr() as *const u32);
            (*(context as *const Box<dyn Fn(u32) + Send + Sync>))(level);
        }
    }
    0
}

/// Starts watching the panel brightness (see [`BrightnessWatch`]).
pub fn watch_brightness(report: impl Fn(u32) + Send + Sync + 'static) -> BrightnessWatch {
    use windows::Win32::System::Power::{DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, PowerSettingRegisterNotification};
    use windows::Win32::UI::WindowsAndMessaging::DEVICE_NOTIFY_CALLBACK;
    const PANEL_BRIGHTNESS: GUID = GUID::from_u128(0x8ffee2c6_2d01_46be_adb9_398addc5b4ff);
    let report: Box<Box<dyn Fn(u32) + Send + Sync>> = Box::new(Box::new(report));
    let context = (&*report as *const Box<dyn Fn(u32) + Send + Sync>).cast::<core::ffi::c_void>();
    let mut params = Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS { Callback: Some(brightness_changed), Context: context.cast_mut() });
    let mut handle: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: the parameters and the context outlive the registration (ended in drop before they go).
    let code = unsafe { PowerSettingRegisterNotification(&PANEL_BRIGHTNESS, DEVICE_NOTIFY_CALLBACK, windows::Win32::Foundation::HANDLE((&mut *params as *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS).cast()), &mut handle) };
    BrightnessWatch { handle: (code == ERROR_SUCCESS).then_some(HPOWERNOTIFY(handle as isize)), report, params }
}

impl Drop for BrightnessWatch {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            // SAFETY: ends the registration; Windows waits for a running callback, so the context goes after.
            let _ = unsafe { windows::Win32::System::Power::PowerSettingUnregisterNotification(handle) };
        }
        let _ = (&self.report, &self.params);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the mode and the plans; changes nothing.
    #[test]
    #[ignore = "live power settings (read-only)"]
    fn live_read_readonly() {
        println!("mode {:?}; plans {:?}", read_mode(), plans().iter().map(|p| (&p.name, p.current)).collect::<Vec<_>>());
    }

    /// Registers and unregisters the power notices (Windows calls once at registration); changes nothing.
    #[test]
    #[ignore = "live power notices (read-only)"]
    fn live_watch_registers_and_ends() {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = std::sync::Arc::clone(&calls);
        let watch = watch(move || {
            seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        std::thread::sleep(std::time::Duration::from_millis(500));
        println!("mode watched {}; calls {}", watch.watches_mode(), calls.load(std::sync::atomic::Ordering::Relaxed));
        drop(watch);
    }
}

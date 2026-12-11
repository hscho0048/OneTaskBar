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

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the mode and the plans; changes nothing.
    #[test]
    #[ignore = "live power settings (read-only)"]
    fn live_read_readonly() {
        println!("mode {:?}; plans {:?}", read_mode(), plans().iter().map(|p| (&p.name, p.current)).collect::<Vec<_>>());
    }
}

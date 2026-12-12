//! Wallpaper and lock-screen preset application (`native/src/system/WallpaperPreset.cpp`).

use std::path::Path;

use otb_core::text::to_wide_null;
use thiserror::Error;
use windows::Storage::StorageFile;
use windows::System::UserProfile::LockScreen;
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_SETDESKWALLPAPER, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SystemParametersInfoW,
};
use windows::core::HSTRING;

use crate::service::ComApartment;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum WallpaperError {
    #[error("저장한 프리셋이 없습니다")]
    EmptyPreset,
    #[error("배경화면 파일을 찾을 수 없습니다: {0}")]
    MissingDesktopFile(String),
    #[error("배경화면을 바꾸지 못했습니다")]
    DesktopFailed,
    #[error("잠금화면 파일을 찾을 수 없습니다: {0}")]
    MissingLockScreenFile(String),
    #[error("잠금화면을 바꾸지 못했습니다 ({0})")]
    LockScreenFailed(String),
}

pub trait WallpaperBackend {
    fn set_desktop_wallpaper(&self, path: &Path) -> Result<(), String>;
    fn set_lock_screen(&self, path: &Path) -> Result<(), String>;
}

/// Validates input paths and applies desktop and/or lock-screen wallpaper (`WallpaperPreset.cpp:100-121`).
pub fn apply_wallpaper_preset(
    backend: &dyn WallpaperBackend,
    desktop: Option<&Path>,
    lock_screen: Option<&Path>,
) -> Result<(), Vec<WallpaperError>> {
    let desktop = desktop.filter(|p| !p.as_os_str().is_empty());
    let lock_screen = lock_screen.filter(|p| !p.as_os_str().is_empty());
    if desktop.is_none() && lock_screen.is_none() {
        return Err(vec![WallpaperError::EmptyPreset]);
    }

    let mut errors = Vec::new();

    if let Some(path) = desktop {
        if !path.is_file() {
            errors.push(WallpaperError::MissingDesktopFile(path.display().to_string()));
        } else if backend.set_desktop_wallpaper(path).is_err() {
            errors.push(WallpaperError::DesktopFailed);
        }
    }

    if let Some(path) = lock_screen {
        if !path.is_file() {
            errors.push(WallpaperError::MissingLockScreenFile(
                path.display().to_string(),
            ));
        } else if let Err(msg) = backend.set_lock_screen(path) {
            errors.push(WallpaperError::LockScreenFailed(msg));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

pub struct WinRtWallpaperBackend;

impl WallpaperBackend for WinRtWallpaperBackend {
    fn set_desktop_wallpaper(&self, path: &Path) -> Result<(), String> {
        let wide = to_wide_null(&path.to_string_lossy());
        // SAFETY: `wide` stays valid and null-terminated for the duration of `SystemParametersInfoW`.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_SETDESKWALLPAPER,
                0,
                Some(wide.as_ptr() as *mut _),
                SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
            )
        };
        ok.map_err(|e| format!("{e}"))
    }

    fn set_lock_screen(&self, path: &Path) -> Result<(), String> {
        let _com = ComApartment::mta();
        let hpath = HSTRING::from(path.as_os_str());
        let file = StorageFile::GetFileFromPathAsync(&hpath)
            .and_then(|op| op.join())
            .map_err(|e| format!("{e}"))?;
        LockScreen::SetImageFileAsync(&file)
            .and_then(|act| act.join())
            .map_err(|e| format!("{e}"))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[derive(Default)]
    struct FakeWallpaper {
        desktop_calls: RefCell<Vec<String>>,
        lock_calls: RefCell<Vec<String>>,
    }

    impl WallpaperBackend for FakeWallpaper {
        fn set_desktop_wallpaper(&self, path: &Path) -> Result<(), String> {
            self.desktop_calls
                .borrow_mut()
                .push(path.to_string_lossy().into_owned());
            Ok(())
        }

        fn set_lock_screen(&self, path: &Path) -> Result<(), String> {
            self.lock_calls
                .borrow_mut()
                .push(path.to_string_lossy().into_owned());
            Ok(())
        }
    }

    #[test]
    fn validates_missing_files_before_calling_os_api() {
        let fake = FakeWallpaper::default();
        assert_eq!(
            apply_wallpaper_preset(&fake, None, None),
            Err(vec![WallpaperError::EmptyPreset])
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let desktop = dir.path().join("desk.jpg");
        std::fs::write(&desktop, b"jpg").expect("write desktop");
        let missing_lock = dir.path().join("missing.jpg");

        let res = apply_wallpaper_preset(&fake, Some(&desktop), Some(&missing_lock));
        assert_eq!(fake.desktop_calls.borrow().len(), 1);
        assert!(fake.lock_calls.borrow().is_empty());
        assert!(matches!(res, Err(errs) if errs.len() == 1));
    }
}

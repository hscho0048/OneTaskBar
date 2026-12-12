//! What the installed app can ask for after setup (`shell/Maintenance.cpp`): connecting Windows notifications, removing
//! an earlier C# installation, and starting a downloaded update.
//!
//! §6.1 P0 #2: C++ ran `Register-Identity.ps1` from the user-writable install folder with `runas`, so whatever had
//! replaced that script ran elevated behind a Windows PowerShell consent prompt. Here the identity package is packed
//! and registered in this process with Windows' own APIs (`IAppxFactory`, `PackageManager.AddPackageByUriAsync` with
//! `AllowUnsigned`, as the C# app did), never elevated: when Windows answers that an administrator is needed, the user
//! is told so and nothing is elevated.
//! §6.1 P0 #3: the update is started from the handle its SHA-256 was read through (`software_update`).
//! `CanInstallUpdate` had no caller and is not ported.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED};
use windows::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CreateProcessW, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows::core::{HSTRING, PWSTR};

/// The C# installation's folder: `%LOCALAPPDATA%\OneTaskBar\App`.
fn installed_app() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|local| PathBuf::from(local).join("OneTaskBar").join("App"))
}

fn own_folder() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// This copy is the installed one (`<App>\Native`): only it may take the app's identity or update itself.
pub fn installed() -> bool {
    match (own_folder(), installed_app()) {
        (Some(own), Some(app)) => own.to_string_lossy().eq_ignore_ascii_case(&app.join("Native").to_string_lossy()),
        _ => false,
    }
}

/// `CanLinkNotifications`: the installed copy with the manifest and logos beside it.
pub fn can_link_notifications() -> bool {
    installed() && own_folder().is_some_and(|f| f.join("Package.appxmanifest").is_file())
}

/// `ClassicPresent`: the C# app, or what its uninstaller left, is still beside the installed native app.
pub fn classic_present() -> bool {
    let script = own_folder().is_some_and(|f| f.join("Remove-Classic.ps1").is_file());
    let app = installed_app();
    installed() && script && app.is_some_and(|a| a.join("OneTaskBar.exe").is_file() || a.join("Uninstall.ps1").is_file())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Failed,
    /// Windows wants an administrator; nothing was elevated.
    NeedsAdministrator,
}

/// The manifest as registered: its `Application` for the C# `OneTaskBar.exe` dropped when that program is gone, and
/// its version raised one revision past an already registered one so Windows takes it (`Register-Identity.ps1`).
pub fn prepare_manifest(manifest: &str, keep_classic: bool, registered: Option<[u16; 4]>) -> Option<String> {
    let mut text = manifest.to_owned();
    if !keep_classic {
        let start = text.find("<Application Id=\"OneTaskBar\"")?;
        let end = start + text[start..].find("</Application>")? + "</Application>".len();
        text.replace_range(start..end, "");
    }
    let identity = text.find("<Identity ")?;
    let at = identity + text[identity..].find(" Version=\"")? + " Version=\"".len();
    let close = at + text[at..].find('"')?;
    let mut version = [0u16; 4];
    for (slot, part) in version.iter_mut().zip(text[at..close].split('.')) {
        *slot = part.parse().ok()?;
    }
    if let Some(old) = registered
        && old >= version
    {
        version = [old[0], old[1], old[2], old[3].checked_add(1)?];
    }
    text.replace_range(at..close, &format!("{}.{}.{}.{}", version[0], version[1], version[2], version[3]));
    Some(text)
}

fn attribute<'a>(text: &'a str, element: &str, name: &str) -> Option<&'a str> {
    let start = text.find(&format!("<{element} "))?;
    let tag = &text[start..start + text[start..].find('>')?];
    let at = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    Some(&tag[at..at + tag[at..].find('"')?])
}

/// The newest registered version of this identity for the current user.
fn registered_version(name: &str, publisher: &str) -> Option<[u16; 4]> {
    let manager = windows::Management::Deployment::PackageManager::new().ok()?;
    let found = manager.FindPackagesByUserSecurityIdNamePublisher(&HSTRING::new(), &HSTRING::from(name), &HSTRING::from(publisher)).ok()?;
    found
        .into_iter()
        .filter_map(|p| p.Id().ok()?.Version().ok())
        .map(|v| [v.Major, v.Minor, v.Build, v.Revision])
        .max()
}

/// `--link-notifications`: packs the identity package into `work` and registers it for the install folder.
/// Blocks for up to 90 s; call it on a worker.
pub fn link_notifications(work: &Path) -> Outcome {
    match link(work) {
        Ok(()) => Outcome::Done,
        Err(e) => {
            tracing::warn!(code = e.code().0, "notification identity not registered");
            let administrator = e.code() == E_ACCESSDENIED || e.code().0 as u32 == 0x8007_3D2B;
            if administrator { Outcome::NeedsAdministrator } else { Outcome::Failed }
        }
    }
}

fn link(work: &Path) -> windows::core::Result<()> {
    let fail = || windows::core::Error::from(windows::Win32::Foundation::E_FAIL);
    if !can_link_notifications() {
        return Err(fail());
    }
    let folder = own_folder().ok_or_else(fail)?;
    let app = installed_app().ok_or_else(fail)?;
    let source = std::fs::read_to_string(folder.join("Package.appxmanifest")).map_err(|_| fail())?;
    let name = attribute(&source, "Identity", "Name").ok_or_else(fail)?.to_owned();
    let publisher = attribute(&source, "Identity", "Publisher").ok_or_else(fail)?.to_owned();
    let manifest = prepare_manifest(&source, app.join("OneTaskBar.exe").is_file(), registered_version(&name, &publisher)).ok_or_else(fail)?;
    std::fs::create_dir_all(work).map_err(|_| fail())?;
    let manifest_file = work.join("AppxManifest.xml");
    std::fs::write(&manifest_file, manifest).map_err(|_| fail())?;
    let package = work.join("OneTaskBar.Identity.msix");
    pack(&manifest_file, &folder.join("assets"), &package)?;

    let manager = windows::Management::Deployment::PackageManager::new()?;
    let options = windows::Management::Deployment::AddPackageOptions::new()?;
    options.SetAllowUnsigned(true)?;
    options.SetDeferRegistrationWhenPackagesAreInUse(true)?;
    options.SetExternalLocationUri(&file_uri(&app, true)?)?;
    let operation = manager.AddPackageByUriAsync(&file_uri(&package, false)?, &options)?;
    let result = operation.join()?;
    let code = result.ExtendedErrorCode()?;
    let _ = std::fs::remove_file(&package);
    if code.is_err() { Err(code.into()) } else { Ok(()) }
}

fn file_uri(path: &Path, folder: bool) -> windows::core::Result<windows::Foundation::Uri> {
    let mut text = path.to_string_lossy().replace('\\', "/");
    if folder && !text.ends_with('/') {
        text.push('/');
    }
    windows::Foundation::Uri::CreateUri(&HSTRING::from(format!("file:///{text}")))
}

/// `IdentityPackage.Build`: the manifest and the three logos, packed with the Windows packaging API (zip32, SHA-256).
fn pack(manifest: &Path, assets: &Path, output: &Path) -> windows::core::Result<()> {
    use windows::Win32::Storage::Packaging::Appx::{APPX_COMPRESSION_OPTION_NORMAL, APPX_PACKAGE_SETTINGS, AppxFactory, IAppxFactory};
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IStream};
    use windows::Win32::UI::Shell::SHCreateStreamOnFileEx;
    use windows::Win32::System::Com::{STGM_CREATE, STGM_READ, STGM_SHARE_DENY_WRITE, STGM_SHARE_EXCLUSIVE, STGM_WRITE};
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    // SAFETY: COM calls on this thread with owned arguments; every interface is released when dropped.
    unsafe {
        let factory: IAppxFactory = CoCreateInstance(&AppxFactory, None, CLSCTX_INPROC_SERVER)?;
        let out: IStream = SHCreateStreamOnFileEx(&HSTRING::from(output.as_os_str()), (STGM_CREATE | STGM_WRITE | STGM_SHARE_EXCLUSIVE).0, FILE_ATTRIBUTE_NORMAL.0, true, None)?;
        let hash = windows::Win32::System::Com::CreateUri(windows::core::w!("http://www.w3.org/2001/04/xmlenc#sha256"), windows::Win32::System::Com::URI_CREATE_FLAGS(0), None)?;
        let settings = APPX_PACKAGE_SETTINGS { forceZip32: true.into(), hashMethod: std::mem::ManuallyDrop::new(Some(hash)) };
        let writer = factory.CreatePackageWriter(&out, &settings);
        drop(std::mem::ManuallyDrop::into_inner(settings.hashMethod));
        let writer = writer?;
        for name in ["StoreLogo.png", "Square150x150Logo.png", "Square44x44Logo.png"] {
            let input: IStream = SHCreateStreamOnFileEx(&HSTRING::from(assets.join(name).as_os_str()), (STGM_READ | STGM_SHARE_DENY_WRITE).0, 0, false, None)?;
            writer.AddPayloadFile(&HSTRING::from(format!("assets\\{name}")), windows::core::w!("image/png"), APPX_COMPRESSION_OPTION_NORMAL, &input)?;
        }
        let xml: IStream = SHCreateStreamOnFileEx(&HSTRING::from(manifest.as_os_str()), (STGM_READ | STGM_SHARE_DENY_WRITE).0, 0, false, None)?;
        writer.Close(&xml)
    }
}

/// `--remove-classic`: `Remove-Classic.ps1` at the user's own level (as in C++; never elevated), waited for up to 150 s.
pub fn remove_classic() -> Outcome {
    if !classic_present() {
        return Outcome::Failed;
    }
    let Some(script) = own_folder().map(|f| f.join("Remove-Classic.ps1")) else {
        return Outcome::Failed;
    };
    let system = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let shell = system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let status = std::process::Command::new(shell)
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(script)
        .stdin(std::process::Stdio::null())
        .status();
    match status.map(|s| s.code()) {
        Ok(Some(0)) => Outcome::Done,
        _ => Outcome::Failed,
    }
}

/// `update::SetupFile`: `%LOCALAPPDATA%\OneTaskBar\Updates\OneTaskBar-Setup.exe`.
pub fn setup_file() -> Option<PathBuf> {
    installed_app().and_then(|app| app.parent().map(|root| root.join("Updates").join("OneTaskBar-Setup.exe")))
}

struct QuietSetup;

impl otb_system::software_update::InstallerLauncher for QuietSetup {
    fn launch_verified(&self, path: &Path, _verified_handle: &std::fs::File) -> Result<(), String> {
        let folder = path.parent().ok_or("no folder")?;
        // The user's own shortcuts stay as they are.
        let mut line: Vec<u16> = format!("\"{}\" --quiet --no-shortcut", path.display()).encode_utf16().chain([0]).collect();
        let startup = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let mut process = PROCESS_INFORMATION::default();
        for flags in [CREATE_BREAKAWAY_FROM_JOB, PROCESS_CREATION_FLAGS(0)] {
            // SAFETY: owned, NUL-terminated buffers that outlive the call.
            let started = unsafe {
                CreateProcessW(&HSTRING::from(path.as_os_str()), Some(PWSTR(line.as_mut_ptr())), None, None, false, flags, None, &HSTRING::from(folder.as_os_str()), &startup, &mut process)
            };
            if started.is_ok() {
                // SAFETY: handles CreateProcessW gave us.
                unsafe {
                    let _ = CloseHandle(process.hThread);
                    let _ = CloseHandle(process.hProcess);
                }
                return Ok(());
            }
        }
        Err(windows::core::Error::from_thread().message())
    }
}

/// `--install-update <sha256>`: starts the downloaded setup quietly only from the handle its digest was read through,
/// and does not wait (the setup program closes every copy of this program, this one too).
pub fn install_update(sha256_hex: &str) -> Outcome {
    let Some(file) = setup_file().filter(|_| installed()) else {
        return Outcome::Failed;
    };
    match otb_system::software_update::verify_digest_and_launch_held(&file, sha256_hex, &QuietSetup) {
        Ok(_) => Outcome::Done,
        Err(e) => {
            tracing::warn!(%e, "update not started");
            Outcome::Failed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"<Package><Identity Name="OneTaskBar.Desktop" Publisher="CN=OneTaskBar" Version="10.0.0.0" ProcessorArchitecture="x64"/><Applications><Application Id="OneTaskBar" Executable="OneTaskBar.exe"><x/></Application><Application Id="Native" Executable="Native\OneTaskBarNative.exe"><x/></Application></Applications></Package>"#;

    #[test]
    fn manifest_drops_the_classic_app_and_raises_past_the_registered_version() {
        let fresh = prepare_manifest(MANIFEST, false, None).expect("prepared");
        assert!(!fresh.contains("Id=\"OneTaskBar\"") && fresh.contains("Id=\"Native\"") && fresh.contains("Version=\"10.0.0.0\""));
        let kept = prepare_manifest(MANIFEST, true, Some([9, 5, 0, 0])).expect("prepared");
        assert!(kept.contains("Id=\"OneTaskBar\"") && kept.contains("Version=\"10.0.0.0\""));
        let raised = prepare_manifest(MANIFEST, true, Some([10, 0, 0, 3])).expect("prepared");
        assert!(raised.contains("Version=\"10.0.0.4\""));
        assert_eq!(attribute(MANIFEST, "Identity", "Publisher"), Some("CN=OneTaskBar"));
    }

    /// The repository's manifest and logos pack into a package; nothing is registered.
    #[test]
    fn identity_package_packs_from_the_repository_manifest() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let dir = tempfile::tempdir().expect("tempdir");
        let source = std::fs::read_to_string(root.join("Package.appxmanifest")).expect("manifest");
        let manifest = dir.path().join("AppxManifest.xml");
        std::fs::write(&manifest, prepare_manifest(&source, false, None).expect("prepared")).expect("written");
        let package = dir.path().join("OneTaskBar.Identity.msix");
        // SAFETY: plain COM initialisation for this test thread.
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        pack(&manifest, &root.join("assets"), &package).expect("packed");
        assert!(std::fs::metadata(&package).expect("package").len() > 1000);
    }
}

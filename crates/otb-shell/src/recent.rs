//! The documents Windows recorded in the user's Recent folder (`StartData.cpp` ReadRecentItems, C# StartRecentFeed):
//! the newest links first, their targets resolved, documents only (no programs, links, folders, hidden or system files,
//! nothing on the network, nothing of this app's own data), each path once. Nothing when the user turned document
//! tracking off. Resolving links costs: a worker's (with COM), and it stops after 700 ms.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use windows::Win32::Storage::FileSystem::GetDriveTypeW;

/// `GetDriveTypeW`'s answers for a local disk and a removable one.
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Shell::{FOLDERID_Recent, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink};
use windows::core::{HSTRING, Interface, w};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentItem {
    pub path: PathBuf,
    pub name: String,
    /// When Windows wrote the link.
    pub when: SystemTime,
}

fn dword(key: windows::core::PCWSTR, value: windows::core::PCWSTR) -> Option<u32> {
    let mut data = 0u32;
    let mut size = 4u32;
    // SAFETY: a DWORD read into a local of that size.
    let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, value, RRF_RT_REG_DWORD, None, Some((&raw mut data).cast()), Some(&mut size)) };
    read.is_ok().then_some(data)
}

/// Document tracking on (`Start_TrackDocs`, the `NoRecentDocsHistory` policy).
pub fn tracking() -> bool {
    let policy = dword(w!(r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer"), w!("NoRecentDocsHistory"));
    let own = dword(w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced"), w!("Start_TrackDocs"));
    policy != Some(1) && own != Some(0)
}

fn recent_folder() -> Option<PathBuf> {
    // SAFETY: the returned buffer is copied and freed here.
    unsafe {
        let folder = SHGetKnownFolderPath(&FOLDERID_Recent, KF_FLAG_DEFAULT, None).ok()?;
        let path = folder.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(folder.0 as *const _));
        path.map(PathBuf::from)
    }
}

/// On a local fixed or removable drive (not a share).
fn local(path: &Path) -> bool {
    let text = path.to_string_lossy();
    if text.starts_with(r"\\") || text.len() < 3 {
        return false;
    }
    let root = HSTRING::from(&text[..3]);
    // SAFETY: a plain drive query.
    let kind = unsafe { GetDriveTypeW(&root) };
    kind == DRIVE_FIXED || kind == DRIVE_REMOVABLE
}

fn target_of(link: &IShellLinkW, file: &Path) -> Option<PathBuf> {
    // SAFETY: loads the link file into this link object and reads its target path.
    unsafe {
        link.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(file.as_os_str()), STGM_READ).ok()?;
        let mut buffer = [0u16; 520];
        link.GetPath(&mut buffer, std::ptr::null_mut(), 0).ok()?;
        let n = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        (n > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..n])))
    }
}

/// Whether a resolved target is a document to show (`ReadRecentItems`' filter); `data` is this app's data folder.
pub fn shown(path: &Path, data: &Path) -> bool {
    let extension = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if extension == "exe" || extension == "lnk" {
        return false;
    }
    let inside = data.parent().is_some_and(|root| path.starts_with(root)) || path.starts_with(data);
    !inside
}

/// The newest `limit` documents (needs COM on the calling thread).
pub fn read(limit: usize, data: &Path) -> Vec<RecentItem> {
    use std::os::windows::fs::MetadataExt;
    let mut result = Vec::new();
    if limit == 0 || !tracking() {
        return result;
    }
    let Some(folder) = recent_folder() else { return result };
    let Ok(entries) = std::fs::read_dir(&folder) else { return result };
    let mut links: Vec<(PathBuf, SystemTime)> = entries
        .filter_map(Result::ok)
        .take(2048)
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?)))
        .collect();
    links.sort_by(|a, b| b.1.cmp(&a.1));
    links.truncate(192);
    // SAFETY: an in-process shell link object for this thread's COM.
    let Ok(link) = (unsafe { CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) }) else { return result };
    let started = Instant::now();
    let mut seen = std::collections::HashSet::new();
    for (file, when) in links {
        if started.elapsed() > Duration::from_millis(700) || result.len() >= limit {
            break;
        }
        let Some(target) = target_of(&link, &file) else { continue };
        if !local(&target) || !local(&file) || !shown(&target, data) {
            continue;
        }
        // FILE_ATTRIBUTE_HIDDEN | SYSTEM | DIRECTORY
        if std::fs::metadata(&target).map_or(true, |m| m.file_attributes() & (0x2 | 0x4 | 0x10) != 0) {
            continue;
        }
        // Links are newest first: the first one of a path is its latest.
        if !seen.insert(target.to_string_lossy().to_lowercase()) {
            continue;
        }
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        result.push(RecentItem { path: target, name, when });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_links_and_the_apps_own_data_are_left_out() {
        let data = Path::new(r"C:\Users\me\AppData\Local\OneTaskBar\Data");
        assert!(shown(Path::new(r"C:\Users\me\Documents\plan.docx"), data));
        assert!(!shown(Path::new(r"C:\Tools\app.EXE"), data));
        assert!(!shown(Path::new(r"C:\Users\me\x.lnk"), data));
        assert!(!shown(Path::new(r"C:\Users\me\AppData\Local\OneTaskBar\App\log.txt"), data));
        assert!(!local(Path::new(r"\\server\share\a.txt")));
    }

    /// Reads this machine's Recent folder (read only).
    #[test]
    fn reads_without_failing() {
        // SAFETY: COM for this test thread.
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
        let items = read(8, Path::new(r"C:\nowhere\Data"));
        assert!(items.len() <= 8);
    }
}

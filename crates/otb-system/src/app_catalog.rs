//! The installed apps as Windows lists them (`native/src/system/AppCatalog.cpp`, C# Catalog.Read): the shell's Apps
//! folder, each with the Start menu folder its shortcut sits in (for grouping), sorted by name; and the kind a name
//! tells (`AppCategories`) for the automatic folders. Blocking: run on a worker thread with COM.

/// An installed app: its shown name, its id (an AppUserModelID or a program's path), and the Start menu folder its
/// shortcut is in (empty for none or a packaged app).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstalledApp {
    pub name: String,
    pub app_id: String,
    pub folder: String,
}

/// Every shortcut under one Start menu "Programs" folder: its shown name (and file name), lower case, to the first
/// folder below Programs (`InternetShortcuts.Folder`), at most `remaining` of them.
fn shortcuts(root: &std::path::Path, below: &std::path::Path, found: &mut std::collections::HashMap<String, String>, remaining: &mut i32) {
    use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName, SIGDN_NORMALDISPLAY};
    let here = root.join(below);
    let Ok(entries) = std::fs::read_dir(&here) else { return };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let file = entry.file_name().to_string_lossy().into_owned();
        if kind.is_dir() {
            // Junctions and links are not followed.
            if !kind.is_symlink() {
                shortcuts(root, &below.join(&file), found, remaining);
            }
            continue;
        }
        let path = std::path::Path::new(&file);
        let Some(extension) = path.extension().map(|e| e.to_string_lossy().to_lowercase()) else { continue };
        if below.as_os_str().is_empty() || !["lnk", "url", "appref-ms"].contains(&extension.as_str()) {
            continue;
        }
        *remaining -= 1;
        if *remaining < 0 {
            return;
        }
        let top = below.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned()).unwrap_or_default();
        let stem = path.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
        found.entry(stem).or_insert_with(|| top.clone());
        // The name Windows shows can differ from the file name (localized shortcuts).
        // SAFETY: a shell item for a file just listed; its name is read once and freed.
        unsafe {
            let wide = windows::core::HSTRING::from(here.join(&file).as_os_str());
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&wide, None)
                && let Ok(name) = item.GetDisplayName(SIGDN_NORMALDISPLAY)
            {
                let shown = name.to_string().unwrap_or_default().to_lowercase();
                windows::Win32::System::Com::CoTaskMemFree(Some(name.0 as *const _));
                if !shown.is_empty() {
                    found.entry(shown).or_insert(top);
                }
            }
        }
    }
}

fn start_menu_folders() -> std::collections::HashMap<String, String> {
    use windows::Win32::UI::Shell::{FOLDERID_CommonPrograms, FOLDERID_Programs, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    let mut found = std::collections::HashMap::new();
    let mut remaining = 1024;
    for id in [FOLDERID_Programs, FOLDERID_CommonPrograms] {
        // SAFETY: the returned path is read once and freed.
        let root = unsafe {
            let Ok(path) = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None) else { continue };
            let text = path.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(path.0 as *const _));
            text
        };
        shortcuts(std::path::Path::new(&root), std::path::Path::new(""), &mut found, &mut remaining);
    }
    found
}

/// The installed apps (`catalog::Read`), at most 4096, sorted by name as the user's locale sorts. The caller's thread
/// must have COM.
pub fn read_installed() -> Vec<InstalledApp> {
    use windows::Win32::UI::Shell::{BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT, SHGetKnownFolderItem, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING};
    let mut apps = Vec::new();
    // SAFETY: shell items of the Apps folder on this COM thread; every name string is freed after it is copied.
    unsafe {
        let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None) else { return apps };
        let Ok(items) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else { return apps };
        let folders = start_menu_folders();
        let name_of = |item: &IShellItem, form| {
            item.GetDisplayName(form)
                .map(|n| {
                    let text = n.to_string().unwrap_or_default();
                    windows::Win32::System::Com::CoTaskMemFree(Some(n.0 as *const _));
                    text
                })
                .unwrap_or_default()
        };
        while apps.len() < 4096 {
            let mut next = [None];
            let mut fetched = 0u32;
            if items.Next(&mut next, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = next[0].take() else { break };
            let (name, app_id) = (name_of(&item, SIGDN_NORMALDISPLAY), name_of(&item, SIGDN_PARENTRELATIVEPARSING));
            if name.is_empty() || app_id.is_empty() {
                continue;
            }
            // Packaged apps have no shortcut of their own.
            let folder = if app_id.contains('!') { String::new() } else { folders.get(&name.to_lowercase()).cloned().unwrap_or_default() };
            apps.push(InstalledApp { name, app_id, folder });
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

/// The kinds a name is tried against, the more specific first; the first word is the folder's name.
const KINDS: &[&[&str]] = &[
    &["삼성", "samsung", "galaxy", "갤럭시", "bixby", "knox", "smartthings", "smart switch", "quick share"],
    &["개발", "visual studio", "vscode", "code", "git", "github", "python", "node", "java", "android studio", "docker", "terminal", "powershell", "cmd", "wsl", "sdk", "jetbrains", "intellij", "pycharm", "postman", "sublime", "unity", "cursor", "claude"],
    &["브라우저", "chrome", "edge", "firefox", "whale", "웨일", "brave", "opera", "vivaldi", "internet", "인터넷", "browser", "브라우저"],
    &["게임", "steam", "epic games", "game", "게임", "riot", "league of legends", "valorant", "minecraft", "blizzard", "battle.net", "ubisoft", "origin", "xbox", "nvidia geforce", "roblox"],
    &["소셜", "kakao", "카카오", "discord", "telegram", "line", "slack", "teams", "zoom", "whatsapp", "메신저", "messenger", "skype", "wechat", "signal"],
    &["Office", "word", "excel", "powerpoint", "outlook", "onenote", "access", "publisher", "한글", "hwp", "hancom", "한컴", "office", "acrobat", "pdf", "notion", "obsidian", "메모", "memo", "notes", "onedrive"],
    &["미디어", "music", "spotify", "vlc", "media player", "potplayer", "video", "영화", "tv", "youtube", "netflix", "photos", "사진", "gallery", "갤러리", "camera", "카메라", "podcast", "음악", "player", "플레이어", "recorder", "녹음", "sharex", "obs", "audacity", "premiere", "capcut", "clip studio"],
    &["디자인", "photoshop", "illustrator", "figma", "paint", "krita", "blender", "gimp", "lightroom", "canva", "sketch", "penup", "after effects", "davinci", "디자인", "studio"],
    &["유틸리티", "settings", "설정", "calculator", "계산기", "notepad", "메모장", "cleaner", "clean", "manager", "tool", "도구", "utility", "update", "업데이트", "diagnos", "drive", "backup", "zip", "7-zip", "winrar", "everything", "registry", "restore", "recovery", "defender", "보안", "security", "antivirus", "vpn", "remote", "원격", "files", "파일", "explorer", "탐색기", "task", "작업", "snipping", "캡처", "clock", "시계", "weather", "날씨", "map", "지도", "store", "스토어", "help", "도움말", "feedback", "피드백", "tips", "팁", "support", "지원"],
];

/// `AppCategories.Contains`: short Latin words must stand alone ("git" is not in "digital").
fn contains(text: &str, word: &str) -> bool {
    if word.chars().count() > 4 || !word.is_ascii() {
        return text.contains(word);
    }
    text.match_indices(word).any(|(at, _)| {
        let before = text[..at].chars().next_back().is_none_or(|c| !c.is_alphabetic());
        let after = text[at + word.len()..].chars().next().is_none_or(|c| !c.is_alphabetic());
        before && after
    })
}

/// The automatic folder an app goes in by its name and key (`catalog::Kind`), `None` for none.
pub fn kind(name: &str, key: &str) -> Option<&'static str> {
    let text = format!("{name} {key}").to_lowercase();
    KINDS.iter().find(|words| words[1..].iter().any(|w| contains(&text, w))).map(|words| words[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_find_their_kind() {
        assert_eq!(kind("Visual Studio Code", "Microsoft.VisualStudioCode"), Some("개발"));
        assert_eq!(kind("Digital Player", "x"), Some("미디어"), "git is not in digital; a player is media");
        assert_eq!(kind("Galaxy Buds", "Samsung.Buds"), Some("삼성"), "the more specific kind first");
        assert_eq!(kind("Calculator", "Microsoft.WindowsCalculator"), Some("유틸리티"));
        assert_eq!(kind("Unknown", "zzz"), None);
    }

    /// Lists this PC's apps; changes nothing.
    #[test]
    #[ignore = "live shell (read-only)"]
    fn live_installed_readonly() {
        // SAFETY: COM for this test thread.
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED) };
        let apps = read_installed();
        println!("{} apps; {} in Start folders", apps.len(), apps.iter().filter(|a| !a.folder.is_empty()).count());
    }
}

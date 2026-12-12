//! The app's side of the settings window (`SettingsActions.cpp`): the pages' writes and actions queued for the owner's
//! loop (they act on panels and windows it holds), the switches that are not in settings.json, and the two questions
//! only a worker can answer (the weather place, the newest release). Nothing reaches the network until the user presses
//! the page's own button.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use otb_settings::pages_b::{Ask, Reply};

/// What a page asked of the app, for the owner's loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsEvent {
    /// A setting was written (its name in settings.json).
    Changed(String),
    Action(String, i32),
}

pub type Queue = Rc<RefCell<Vec<SettingsEvent>>>;

pub struct AppHost {
    pub queue: Queue,
    /// The switches the app knows outside settings.json, as the owner last told them.
    pub states: Rc<RefCell<HashMap<&'static str, bool>>>,
}

impl otb_settings::model::Host for AppHost {
    fn changed(&self, key: &str) {
        self.queue.borrow_mut().push(SettingsEvent::Changed(key.to_owned()));
    }

    fn action(&self, name: &str, value: i32) -> String {
        self.queue.borrow_mut().push(SettingsEvent::Action(name.to_owned(), value));
        String::new()
    }

    fn state(&self, name: &str) -> bool {
        self.states.borrow().get(name).copied().unwrap_or(false)
    }
}

pub struct AppAsk;

impl Ask for AppAsk {
    /// `WeatherService.SetPlace`: Open-Meteo's place search, then the place and its coordinates written.
    fn place(&self, place: String, reply: Reply) {
        let spawned = std::thread::Builder::new().name("weather-place".into()).spawn(move || {
            let place = place.trim().to_owned();
            let store = otb_storage::DataStore::from_env();
            if place.is_empty() {
                let cleared = store.edit_settings_map(|m| {
                    m.insert("WeatherPlace".into(), serde_json::Value::Null);
                });
                reply(otb_i18n::t(if cleared.is_ok() { "날씨 위치를 지웠습니다" } else { "설정을 저장하지 못했습니다" }));
                return;
            }
            match otb_system::weather::Weather::find_place(&place) {
                Some((found, latitude, longitude)) => {
                    let saved = store.edit_settings_map(|m| {
                        m.insert("WeatherPlace".into(), serde_json::Value::String(found.clone()));
                        m.insert("WeatherLatitude".into(), serde_json::Value::from(latitude));
                        m.insert("WeatherLongitude".into(), serde_json::Value::from(longitude));
                    });
                    reply(if saved.is_ok() { format!("{} · {found}", otb_i18n::t("날씨 위치를 저장했습니다")) } else { otb_i18n::t("설정을 저장하지 못했습니다") });
                }
                None => reply(otb_i18n::t("그 지역을 찾지 못했습니다")),
            }
        });
        if spawned.is_err() {
            tracing::warn!("no worker for the place lookup");
        }
    }

    /// "업데이트 확인": GitHub's releases, compared with this build's version.
    fn update(&self, betas: bool, reply: Reply) {
        let spawned = std::thread::Builder::new().name("update-check".into()).spawn(move || {
            let body = otb_system::weather::download("api.github.com", "/repos/Bundelldebug/OneTaskBar/releases?per_page=10");
            let Some(list) = body.and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).and_then(|v| v.as_array().cloned()) else {
                reply(otb_i18n::t("GitHub에서 릴리스 정보를 받지 못했습니다"));
                return;
            };
            let newest = list
                .iter()
                .filter(|r| betas || !r.get("prerelease").and_then(serde_json::Value::as_bool).unwrap_or(false))
                .filter_map(|r| r.get("tag_name").and_then(serde_json::Value::as_str))
                .filter_map(otb_system::software_update::SemVerRelease::parse)
                .reduce(|a, b| if b.is_newer_than(&a) { b } else { a });
            let current = otb_system::software_update::SemVerRelease::parse(env!("CARGO_PKG_VERSION"));
            match (newest, current) {
                (Some(n), Some(c)) if n.is_newer_than(&c) => reply(format!("{} {}.{}.{}{}", otb_i18n::t("새 버전이 있습니다:"), n.version[0], n.version[1], n.version[2], if n.suffix.is_empty() { String::new() } else { format!("-{}", n.suffix) })),
                (Some(_), Some(_)) => reply(otb_i18n::t("최신 버전입니다")),
                _ => reply(otb_i18n::t("릴리스 정보를 읽지 못했습니다")),
            }
        });
        if spawned.is_err() {
            tracing::warn!("no worker for the update check");
        }
    }
}

/// The app runs with its package identity (the notification link is made).
pub fn has_identity() -> bool {
    let mut length = 0u32;
    // SAFETY: a size query with no buffer.
    let code = unsafe { windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName(&mut length, None) };
    code != windows::Win32::Foundation::APPMODEL_ERROR_NO_PACKAGE
}

/// A yes/no question over the settings window.
pub fn confirm(owner: isize, question: &str) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO, MessageBoxW};
    let text = windows::core::HSTRING::from(otb_i18n::t(question));
    // SAFETY: a modal box over our own window.
    unsafe { MessageBoxW(Some(windows::Win32::Foundation::HWND(owner as *mut _)), &text, windows::core::w!("One TaskBar"), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) == IDYES }
}

fn worker(name: &str, work: impl FnOnce() + Send + 'static) {
    if std::thread::Builder::new().name(name.into()).spawn(work).is_err() {
        tracing::warn!(name, "no worker");
    }
}

/// `BeginLinkNotifications`: packs and registers the identity package on a worker (never elevated, §6.1 P0 #2).
pub fn link_notifications(reply: Reply) {
    worker("link-notifications", move || {
        // SAFETY: COM for this worker thread.
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        let work = otb_storage::DataStore::from_env().data_dir().join("notification-identity");
        let line = match otb_shell::maintenance::link_notifications(&work) {
            otb_shell::maintenance::Outcome::Done => "Windows 알림을 연결했습니다. One TaskBar를 다시 시작하면 적용됩니다",
            otb_shell::maintenance::Outcome::NeedsAdministrator => "Windows가 관리자 권한을 요구해 연결하지 못했습니다",
            otb_shell::maintenance::Outcome::Failed => "Windows 알림을 연결하지 못했습니다",
        };
        reply(otb_i18n::t(line));
    });
}

/// "이전 C# 버전 삭제" on a worker.
pub fn remove_classic(reply: Reply) {
    worker("remove-classic", move || {
        let done = otb_shell::maintenance::remove_classic() == otb_shell::maintenance::Outcome::Done;
        reply(otb_i18n::t(if done { "이전 C# 버전을 삭제했습니다" } else { "이전 C# 버전을 삭제하지 못했습니다. C# 버전을 종료한 뒤 다시 시도해 주세요" }));
    });
}

/// `RestartApp`: the sign-in task follows the switch, then this program starts again (`--replace` or not) with its
/// settings open, waiting for this run to end (`--after`). The caller quits on true.
pub fn restart(replace: bool) -> bool {
    otb_shell::logon::update(replace);
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut command = std::process::Command::new(exe);
    if replace {
        command.arg("--replace");
    }
    command.args(["--settings", "--after", &std::process::id().to_string()]).spawn().is_ok()
}

/// "바탕화면 우클릭 메뉴에 위젯 추가": written by the copy outside the package, on a worker.
pub fn desktop_menu(on: bool, reply: Reply) {
    worker("desktop-menu", move || {
        // SAFETY: COM for the Task Scheduler on this worker.
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        let outcome = otb_shell::outside::run(if on { "--desktop-menu on" } else { "--desktop-menu off" }, 20);
        let line = match outcome {
            otb_shell::outside::Outcome::Done if on => "바탕화면 우클릭 메뉴에 위젯 추가를 넣었습니다",
            otb_shell::outside::Outcome::Done => "바탕화면 우클릭 메뉴에서 뺐습니다",
            _ => "우클릭 메뉴를 바꾸지 못했습니다",
        };
        reply(otb_i18n::t(line));
    });
}

/// "관리자 권한 창 지원": Windows asks once (`admin::Set`), on a worker; switched on, the helper starts.
pub fn admin(on: bool, control: isize, reply: Reply) {
    worker("admin", move || {
        // SAFETY: COM for the Task Scheduler on this worker.
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        let line = otb_shell::admin::set(on);
        if on {
            otb_shell::admin::connect(control);
        }
        reply(otb_i18n::t(line));
    });
}

/// `ApplyWallpaper`: the saved preset's desktop and lock-screen pictures, set on a worker. The line to show now.
pub fn apply_wallpaper(reply: Reply) -> &'static str {
    let settings = otb_storage::DataStore::from_env().load_value("settings.json").ok().flatten().unwrap_or_default();
    let path = |key: &str| settings.get(key).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(std::path::PathBuf::from);
    let (desktop, lock) = (path("PresetDesktopWallpaper"), path("PresetLockScreen"));
    if desktop.is_none() && lock.is_none() {
        return "저장한 프리셋이 없습니다";
    }
    worker("wallpaper", move || {
        // SAFETY: COM for WinRT on this worker.
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        let done = otb_winrt::wallpaper_preset::apply_wallpaper_preset(&otb_winrt::wallpaper_preset::WinRtWallpaperBackend, desktop.as_deref(), lock.as_deref());
        reply(otb_i18n::t(if done.is_ok() { "프리셋을 적용했습니다" } else { "프리셋을 적용하지 못했습니다" }));
    });
    "프리셋을 적용하는 중입니다"
}

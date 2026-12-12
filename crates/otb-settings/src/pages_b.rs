//! The pages Panels, Start and search, Desktop widgets, Live activity (media, clock, weather), Charge sound, PC
//! compatibility, Recovery and About, the "미구현 기능" gathering and the order (`SettingsPages.cpp`).

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

use crate::dialogs::{SOUNDS, pick_file};
use crate::model::*;

/// A line a worker answers with later (the update check, the weather place): shown in its note, the window woken.
#[derive(Clone, Default)]
pub struct Line(pub Arc<Mutex<String>>);

impl Line {
    pub fn get(&self) -> String {
        self.0.lock().map(|l| l.clone()).unwrap_or_default()
    }

    /// A reply a worker may call: stores the line and wakes `window` (WM_NULL), which reads it at its next frame.
    pub fn reply(&self, window: isize) -> Reply {
        let slot = Arc::clone(&self.0);
        Box::new(move |text: String| {
            if let Ok(mut line) = slot.lock() {
                *line = text;
            }
            // SAFETY: a stale window only makes the post fail.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(Some(windows::Win32::Foundation::HWND(window as *mut _)), 0, Default::default(), Default::default());
            }
        })
    }
}

/// May be called more than once (a download's progress); the last line stays.
pub type Reply = Box<dyn Fn(String) + Send>;

/// What only a worker can answer for the pages.
pub trait Ask {
    /// "날씨 위치" 적용: looks the place up (blocking: on a worker) and stores it; the line to show.
    fn place(&self, place: String, reply: Reply);
    /// "업데이트 확인": asks GitHub (on a worker); the line to show.
    fn update(&self, betas: bool, reply: Reply);
    /// "업데이트 설치": the first press downloads and checks the setup the last check found, the next one starts it.
    fn install(&self, _reply: Reply) {}
}

fn owner(w: &Writer) -> isize {
    w.0.window.get()
}

/// A sound file row group: the name, then choose / listen / clear.
fn sound_blocks(rows: &mut Vec<Block>, w: &Writer, file_key: &'static str, enabled_key: &'static str, pick_title: &'static str, pick_label: &str, play: &'static str) {
    let mut name = note("", [15.0, 3.0, 15.0, 7.0]);
    let wt = w.clone();
    name.text = Some(Rc::new(move || {
        let file = wt.text(file_key, "");
        if file.is_empty() { otb_i18n::t("선택한 파일 없음") } else { file_name(&file) }
    }));
    rows.push(name);
    let wb = w.clone();
    rows.push(buttons(
        &[pick_label, "미리 듣기", "파일 지우기"],
        move |button| {
            if button == 1 {
                wb.act(play, 0);
                return;
            }
            let file = if button == 0 { pick_file(owner(&wb), pick_title, SOUNDS) } else { String::new() };
            if button == 0 && file.is_empty() {
                return;
            }
            wb.write(enabled_key, |m| {
                m.insert(file_key.into(), if file.is_empty() { Value::Null } else { Value::String(file.clone()) });
                m.insert(enabled_key.into(), Value::Bool(!file.is_empty()));
            });
        },
        [12.0, 0.0, 12.0, 12.0],
    ));
}

pub fn panels(w: &Writer) -> Section {
    let mut rows = vec![heading("알림")];
    rows.push(choice(w, "알림센터", "시계와 알림 버튼에서 열 화면", "NativeNotifications", false, "One TaskBar", "Windows 기본"));
    rows.push(pref(w, "One Taskbar 알림 팝업", "Windows 알림을 둥근 블러 카드로 표시합니다. 방해 금지와 앱별 배너 설정을 따릅니다", "NotificationPopups", true));
    rows.push(pref(w, "알림 표시 점", "독의 시계 위에 받은 알림 수를 작은 점으로 표시합니다. 알림센터를 열면 사라집니다", "NotificationBadge", true));
    rows.push(pref(w, "사용자 알림음", "새 알림 팝업에 선택한 소리를 재생합니다. Windows 알림음은 Windows 설정에서 끌 수 있습니다", "NotificationSoundEnabled", false));
    sound_blocks(&mut rows, w, "NotificationSoundFile", "NotificationSoundEnabled", "알림음 선택", "알림음 선택", "sound-notification");
    let wa = w.clone();
    let mut link = buttons(&["Windows 알림 연결 · 권한 관리"], move |_| wa.act("notification-access", 0), [12.0, 5.0, 12.0, 12.0]);
    link.stretch = true;
    rows.push(link);
    rows.push(heading("패널과 창 전환"));
    rows.push(choice(w, "빠른 설정", "Wi-Fi·소리·배터리 버튼에서 열 화면", "NativeQuickSettings", false, "One TaskBar", "Windows 기본"));
    rows.push(choice(w, "데스크톱 전환", "독 버튼과 Win+Tab에서 열 화면", "NativeTaskView", false, "One TaskBar", "Windows 기본"));
    rows.push(choice(w, "숨겨진 트레이 아이콘", "상태 영역의 화살표에서 열 화면", "NativeTrayOverflow", false, "One TaskBar", "Windows 기본"));
    let (old, new) = (w.clone(), w.clone());
    rows.push(pref(w, "8.5에서 주변 기기 연결 대신 Galaxy Buds 열기", "Galaxy Buds 앱 설치가 필요합니다", "QuickGalaxyBuds", false).when(move || old.int("UIVersion", 85) < 90));
    rows.push(note("9.0에서는 주변 기기 연결과 Galaxy Buds를 각각 배치할 수 있습니다. 빠른 설정의 배치 편집 → 항목 추가에서 선택하세요.", [15.0, 12.0, 15.0, 12.0]).when(move || new.int("UIVersion", 85) >= 90));
    rows.push(heading("입력"));
    rows.push(pref(w, "슬라이더 스크롤 조절", "밝기·음량·재생 위치 위에서 휠이나 트랙패드 스크롤로 값을 바꿉니다. 기본은 꺼짐입니다", "QuickSliderScroll", false));
    rows.push(pref(w, "패널 카드 윤곽선", "빠른 설정 카드, 검색의 추천 앱·검색 기록 등에 얇은 테두리를 그려 배경과 구분합니다", "PanelOutline", false));
    Section::new("패널 선택", "notification", rows)
}

pub fn launcher(w: &Writer) -> Section {
    let mut rows = vec![heading("시작과 검색")];
    rows.push(pref(w, "시작 화면에 휴대폰 영역 표시", "끄면 휴대폰과 연결 영역 없이 시작 화면이 더 작게 열립니다", "StartPhonePanel", true));
    rows.push(choice(w, "독의 시작 버튼", "버튼 모양과 눌렀을 때 열 화면", "NativeStartButton", false, "One Taskbar", "Windows 시작"));
    rows.push(choice(w, "키보드 시작 키", "Windows 키만 눌렀을 때 열 화면", "NativeStartKey", true, "One Taskbar", "Windows 시작"));
    rows.push(choice(w, "검색 버튼", "독과 앱 화면의 검색 버튼에서 열 화면", "NativeSearch", false, "런처 검색", "Windows 검색"));
    rows.push(heading("창 전환"));
    rows.push(choice(w, "Alt+Tab 창 전환", "작업표시줄 대체 모드에서 사용할 창 전환 화면", "NativeAltTab", false, "One Taskbar", "Windows 기본"));
    rows.push(heading("앱 정리"));
    rows.push(pref(w, "Windows 시작 메뉴 폴더로 정리", "앱 화면에서 Windows 시작 메뉴의 폴더별로 앱을 모읍니다", "GroupAppsByStartMenu", false));
    rows.push(pref(w, "앱 자동 폴더 정리", "앱 화면에서 브라우저·게임·미디어처럼 비슷한 앱을 큰 폴더로 자동으로 묶습니다", "AutoFolderApps", false));
    crate::pages_a::material_blocks(&mut rows, w, false);
    Section::new("시작과 검색", "search", rows)
}

pub fn widgets(w: &Writer) -> Section {
    let mut rows = vec![heading("위젯 배치")];
    rows.push(pref(w, "바탕화면 위젯 표시", "시계, 배터리, 미디어와 빠른 설정 기능을 바탕화면에 배치합니다", "DesktopWidgets", false));
    // The switch shows what is in the registry, not what was saved: it is written only when turned here.
    let (wg, ws) = (w.clone(), w.clone());
    rows.push(toggle("바탕화면 우클릭 메뉴에 위젯 추가", "Windows 11에서는 우클릭 후 ‘더 많은 옵션 표시’ 안에 나타납니다", move || wg.state("desktop-menu"), move |v| ws.act("desktop-menu", v.into())));
    let wa = w.clone();
    rows.push(buttons(
        &["위젯 추가 및 배치 편집", "위젯 정리", "기본 배치로 바꾸기"],
        move |b| wa.act(["widgets-add", "widgets-arrange", "widgets-default"][b.min(2)], 0),
        [12.0, 10.0, 12.0, 12.0],
    ));
    rows.push(heading("위젯 재질"));
    let wv = w.clone();
    rows.push(pref(w, "글래스 재질", "UI 9.5에서 위젯에 패널과 같은 글래스 재질을 씁니다. 끄면 아래 불투명도와 블러를 직접 정합니다", "WidgetGlass", true).when(move || wv.int("UIVersion", 85) >= 95));
    let manual = |w: &Writer| {
        let w = w.clone();
        move || w.int("UIVersion", 85) < 95 || !w.flag("WidgetGlass", true)
    };
    rows.push(pref_slider(w, "위젯 불투명도", "brightness", "WidgetOpacity", 100, 10, 100, 5, "%").when(manual(w)));
    rows.push(pref_slider(w, "위젯 블러", "photo", "WidgetBlur", 0, 0, 40, 2, "").when(manual(w)));
    rows.push(heading("위젯 색 모드"));
    rows.push(pref_chips(w, "위젯 색 모드", &["Windows 따르기", "라이트", "다크"], 3, "WidgetTheme", 0));
    rows.push(pref(w, "위젯 윤곽선", "모든 위젯 가장자리에 얇은 윤곽선을 둘러 배경화면과 구분되게 합니다", "WidgetOutline", true));
    rows.push(pref_slider(w, "배터리 링 굵기", "battery", "WidgetRingThickness", 5, 2, 8, 1, " px").with_detail("배터리 위젯의 원형 링 두께입니다. 충전 중인 PC는 작업표시줄 충전 아이콘과 같은 색으로 표시됩니다"));
    rows.push(note("위젯마다 배경을 없애려면 위젯을 오른쪽 클릭한 뒤 '배경 제거'를 누르세요.", [17.0, 6.0, 17.0, 6.0]));
    Section::new("바탕화면 위젯", "apps", rows)
}

/// The full-screen board's tiles: the saved list, or C#'s defaults when the key is missing.
fn board_tiles(w: &Writer) -> Vec<String> {
    if w.0.prefs.borrow().has("FullscreenTiles") {
        w.list("FullscreenTiles")
    } else {
        ["weather:2x2", "moon:1x1", "rain:1x1", "gauges:2x1", "calendar:2x2", "todo:2x2"].map(String::from).to_vec()
    }
}

pub fn media(w: &Writer, ask: &Rc<dyn Ask>, place_line: &Line) -> Section {
    let mut rows = vec![heading("전체화면 미디어")];
    let wa = w.clone();
    let mut open = buttons(&["전체화면 미디어 열기"], move |_| wa.act("fullscreen-media", 0), [15.0, 8.0, 15.0, 12.0]);
    open.stretch = true;
    rows.push(open);
    rows.push(pref_slider(w, "전체화면 미디어 시계 크기", "focus", "FullscreenClockPercent", 100, 50, 200, 5, "%"));
    rows.push(heading("접힌 화면 위젯"));
    rows.push(pref(w, "접힌 화면 위젯", "전체화면 미디어를 접으면 시간 아래에 위젯을 표시합니다", "FullscreenWidgets", true));
    rows.push(note("접힌 화면의 위젯을 오른쪽 클릭하면 크기를 바꾸거나 순서를 옮기고, 추가·제거할 수 있습니다.", [17.0, 10.0, 17.0, 10.0]));
    // The per-widget size list, folded behind a chip.
    let mut sizes = Block { title: "위젯별 크기를 목록에서 고르기".into(), detail: "위젯별 크기 목록 접기".into(), chip: true, ..Block::new(Kind::Expander) };
    for family in &otb_desktop_families() {
        let tokens: Vec<String> = std::iter::once(String::new()).chain(family.1.iter().map(|s| format!("{}:{s}", family.0))).collect();
        let labels: Vec<String> = std::iter::once(otb_i18n::t("표시 안 함")).chain(family.1.iter().map(|s| s.replacen('x', "×", 1))).collect();
        let key = family.0;
        let (wg, ws, tg) = (w.clone(), w.clone(), tokens.clone());
        sizes.children.push(combo(
            family.2,
            labels,
            move || {
                let saved = board_tiles(&wg);
                tg.iter().skip(1).position(|t| saved.contains(t)).map_or(0, |i| i as i32 + 1)
            },
            move |index| {
                // SetFullscreenTile: a changed size keeps its place, a new tile goes last.
                let mut current = board_tiles(&ws);
                let at = current.iter().position(|t| t.split(':').next() == Some(key));
                match (index, at) {
                    (0, Some(at)) => {
                        current.remove(at);
                    }
                    (0, None) => {}
                    (i, Some(at)) => current[at] = tokens[i as usize].clone(),
                    (i, None) => current.push(tokens[i as usize].clone()),
                }
                ws.set_list("FullscreenTiles", &current);
            },
        ));
    }
    rows.push(sizes);
    rows.push(heading("빠른 실행 버튼"));
    let values: Vec<String> = std::iter::once(String::new()).chain(otb_quick_specs().iter().map(|s| s.0.to_owned())).collect();
    let labels: Vec<String> = std::iter::once(otb_i18n::t("없음")).chain(otb_quick_specs().iter().map(|s| otb_i18n::t(s.1))).collect();
    for slot in 0..2usize {
        let actions = |w: &Writer| -> Vec<String> {
            // An empty saved list means none; only a missing one takes the defaults.
            let mut saved = if w.0.prefs.borrow().has("FullscreenActions") { w.list("FullscreenActions") } else { vec!["capture".into(), "mute".into()] };
            saved.resize(2, String::new());
            saved
        };
        let (wg, ws, vg, vs) = (w.clone(), w.clone(), values.clone(), values.clone());
        rows.push(combo(
            if slot == 0 { "첫 번째 빠른 실행 버튼" } else { "두 번째 빠른 실행 버튼" },
            labels.clone(),
            move || vg.iter().position(|v| *v == actions(&wg)[slot]).map_or(0, |i| i as i32),
            move |index| {
                let mut next = actions(&ws);
                next[slot] = vs.get(index as usize).cloned().unwrap_or_default();
                // The second picker keeps slot 1 even when slot 0 is empty; only trailing empty slots go.
                while next.last().is_some_and(String::is_empty) {
                    next.pop();
                }
                ws.set_list("FullscreenActions", &next);
            },
        ));
    }
    rows.push(heading("YouTube 커버"));
    let detail = format!(
        "{}{}",
        if w.text("YouTubeArtworkTrack", "").is_empty() { String::new() } else { otb_i18n::t("현재 영상만 허용됨 · ") },
        otb_i18n::t("웨일·크롬·엣지·삼성 인터넷의 방문 기록에서 재생 중인 제목과 같은 YouTube 영상을 찾아, YouTube 이미지 서버에서 고화질 커버를 가져옵니다")
    );
    let (wg, ws) = (w.clone(), w.clone());
    rows.push(toggle("YouTube 고화질 커버", &detail, move || wg.flag("YouTubeHighResArtwork", false), move |v| {
        ws.write("YouTubeHighResArtwork", |m| {
            m.insert("YouTubeHighResArtwork".into(), Value::Bool(v));
            m.insert("YouTubeArtworkTrack".into(), Value::Null);
        });
    }));
    rows.push(heading("시계"));
    let zones = ["GMT Standard Time", "Eastern Standard Time", "Pacific Standard Time", "Romance Standard Time", "Tokyo Standard Time", "China Standard Time", "AUS Eastern Standard Time", "UTC", "Korea Standard Time"];
    let names = ["런던", "뉴욕", "로스앤젤레스", "파리", "도쿄", "베이징", "시드니", "UTC", "서울"];
    rows.push(text_combo(w, "듀얼 시계 도시", "DualClockZone", "GMT Standard Time", zones.map(String::from).to_vec(), names.map(otb_i18n::t).to_vec()));
    rows.push(heading("날씨 위치"));
    rows.push(pref(w, "PC 위치 자동 사용", "Windows 위치 서비스로 찾은 대략의 좌표로 날씨를 조회합니다. Windows 위치 권한이 켜져 있어야 합니다", "WeatherAutoLocation", false));
    rows.push(note("입력한 지역 이름과 좌표가 날씨 조회를 위해 날씨 제공 서비스로 전송됩니다. 자동 위치를 끄고 비워 두면 전송하지 않습니다.", [15.0, 0.0, 15.0, 6.0]));
    let mut input = Block { title: "적용".into(), ..Block::new(Kind::Input) };
    let wt = w.clone();
    input.text = Some(Rc::new(move || wt.text("WeatherPlace", "")));
    // WeatherService.SetPlace looks the name up first; its line shows under the box.
    let (ws, asker, line) = (w.clone(), Rc::clone(ask), place_line.clone());
    input.submit = Some(Rc::new(move |value: &str| {
        line.reply(owner(&ws))(otb_i18n::t("찾는 중…"));
        asker.place(value.to_owned(), line.reply(owner(&ws)));
    }));
    rows.push(input);
    let mut found = note("", [15.0, 4.0, 15.0, 4.0]);
    let lf = place_line.clone();
    found.text = Some(Rc::new(move || lf.get()));
    rows.push(found);
    rows.push(Block { muted: false, ..note("The Weather Channel API 키", [15.0, 10.0, 15.0, 2.0]) });
    rows.push(note(
        "The Weather Company에서 발급받은 키가 있어야 합니다. 키가 없거나 조회에 실패하면 Open-Meteo를 사용합니다. 키는 이 PC의 설정 파일에 그대로 저장됩니다.",
        [15.0, 0.0, 15.0, 6.0],
    ));
    let mut key = Block { title: "저장".into(), masked: true, ..Block::new(Kind::Input) };
    key.margin[3] = 12.0;
    let (wt, ws) = (w.clone(), w.clone());
    key.text = Some(Rc::new(move || wt.text("WeatherChannelKey", "")));
    key.submit = Some(Rc::new(move |value: &str| {
        ws.set_text("WeatherChannelKey", value);
    }));
    rows.push(key);
    Section::new("라이브 액티비티", "play", rows)
}

/// The full-screen board's families: key, sizes, title.
fn otb_desktop_families() -> Vec<(&'static str, &'static [&'static str], &'static str)> {
    otb_desktop::fullscreen_board::FAMILIES.iter().map(|f| (f.key, f.spans, f.title)).collect()
}

/// The quick actions the board's buttons may hold: key, title (the quick settings catalog's order).
fn otb_quick_specs() -> Vec<(&'static str, &'static str)> {
    otb_launcher::quick_model::order().into_iter().filter_map(otb_launcher::quick_model::find).map(|s| (s.key, s.title)).collect()
}

pub fn charge_sound(w: &Writer) -> Section {
    let mut rows = vec![heading("충전 연결음"), pref(w, "충전 연결음", "충전기를 새로 연결하면 선택한 소리 파일을 재생합니다", "ChargeSoundEnabled", false)];
    sound_blocks(&mut rows, w, "ChargeSoundFile", "ChargeSoundEnabled", "충전 연결음 선택", "소리 파일 선택", "sound-charge");
    Section::new("충전 소리", "volume", rows)
}

pub fn hardware(w: &Writer) -> Section {
    let mut rows = vec![heading("성능과 전력")];
    let wv = w.clone();
    rows.push(
        pref(w, "가벼운 효과", "포인터를 따라 움직이는 유리 빛, 리퀴드 글래스, 미디어 전환의 배경 흐림을 끄고 파형·제목 갱신을 줄입니다. 사양이 낮은 PC는 자동으로 켜집니다", "LightEffects", false)
            .when(move || wv.int("UIVersion", 85) >= 95),
    );
    rows.push(pref(w, "60Hz 모드", "120Hz 화면에서도 애니메이션을 60프레임으로 제한해 발열과 전력 사용을 줄입니다. 앱을 다시 시작하면 적용됩니다", "Limit60Hz", false));
    rows.push(heading("배터리 표시"));
    rows.push(pref(w, "작업표시줄 배터리를 출력(W)으로 표시", "노트북에서 작업표시줄 배터리의 숫자를 퍼센트 대신 현재 충전·방전 전력(W)으로 보여 줍니다", "DockPowerWatts", false));
    rows.push(pref(w, "빠른 설정 배터리를 출력(W)으로 표시", "빠른 설정창의 배터리 숫자를 현재 전력(W)으로 보여 줍니다. 빠른 설정창의 배터리 옆 %/W 버튼으로도 바꿀 수 있습니다", "QuickPowerWatts", false));
    rows.push(pref(w, "빠른 설정: 충전 중에만 충전 W 표시", "켜면 빠른 설정 배터리가 충전기에 연결됐을 때만 현재 충전 와트를 보여 주고, 뽑으면 퍼센트로 돌아갑니다", "QuickPowerChargeOnly", false));
    rows.push(heading("블루투스와 Galaxy Buds"));
    rows.push(pref(w, "Galaxy Buds 연결 팝업", "버즈 연결 정보를 오른쪽 아래에 표시합니다. 등록된 기기의 상태 변경만 감지합니다", "BudsConnectionPopups", true));
    rows.push(heading("외장 모니터"));
    rows.push(pref_chips(w, "외장 모니터 밝기 조절", &["자동", "항상 켜기", "끄기"], 3, "MonitorBrightnessMode", 0));
    rows.push(note(
        "빠른 설정 밝기 슬라이더와 밝기 단축키로 DDC/CI를 지원하는 외장 모니터의 실제 밝기도 바꿉니다. 자동은 노트북처럼 내장 화면이 있으면 내장 화면만 조절합니다.",
        [17.0, 2.0, 17.0, 10.0],
    ));
    rows.push(heading("관리자 권한 창"));
    let (wg, ws) = (w.clone(), w.clone());
    rows.push(toggle(
        "관리자 권한 창 지원",
        "관리자 권한으로 실행한 게임에서도 Alt+Tab 창 전환이 되고, 최소화된 관리자 권한 창을 독에서 눌러 다시 켤 수 있습니다. 켜거나 끌 때 Windows 확인이 한 번 나옵니다. One TaskBar 본체는 일반 권한으로 실행되므로 알림 연결도 그대로 쓸 수 있습니다",
        move || wg.state("admin"),
        move |v| ws.act("admin", v.into()),
    ));
    rows.push(heading("전력 표시"));
    let mut power = Block {
        title: "배터리 없는 PC 전력 표시".into(),
        detail: "0: 숨김 · 1~9999 W: 이 PC의 최대 전력. 실시간 표시를 켜면 이 값을 기준으로 현재 사용량을 계산합니다".into(),
        high: 9999,
        ..Block::new(Kind::Power)
    };
    let (wg, ws) = (w.clone(), w.clone());
    power.get = Some(Rc::new(move || wg.int("DesktopPowerWatts", 0).clamp(0, 9999)));
    power.set = Some(Rc::new(move |v| {
        ws.set_int("DesktopPowerWatts", v);
    }));
    rows.push(power);
    rows.push(pref(
        w,
        "PC 전력 실시간 표시",
        "배터리 없는 PC에서 위 최대 W를 기준으로 현재 사용량을 계산해 아이콘을 채웁니다. Energy Meter 센서가 있으면 그 값을, 없으면 CPU 사용률과 NVIDIA 그래픽카드 측정값으로 추정합니다",
        "DesktopPowerLive",
        true,
    ));
    rows.push(
        pref_slider(w, "전력 보정 (W)", "bolt", "PowerCalibration", 0, -300, 300, 5, " W")
            .with_detail("추정값에 더하거나 뺄 값입니다. 전력계나 스마트 플러그의 실제 값과 맞을 때까지 조절하세요. 노트북은 배터리가 알려 주는 값을 그대로 씁니다"),
    );
    rows.push(pref(w, "PC 배터리 영역을 충전 아이콘으로 표시", "배터리 없는 PC에서도 작업표시줄과 빠른 설정의 배터리 영역을 충전 중 모양(번개, 충전 색, 흰 숫자)으로 그립니다", "DesktopChargeIcon", false));
    Section::new("PC 호환성", "computer", rows)
}

pub fn recovery(w: &Writer) -> Section {
    Section::new("복구", "shield", vec![heading("긴급 종료"), pref(w, "긴급 종료 단축키", "Ctrl + Shift + Tab + 1 · One TaskBar 종료 및 Windows 작업표시줄 복원", "EmergencyExit", true)])
}

fn info(label: &str, value: &str) -> Block {
    Block { title: label.to_owned(), detail: value.to_owned(), ..Block::new(Kind::Info) }
}

pub fn about(w: &Writer, ask: &Rc<dyn Ask>, answer: &Line, classic: bool) -> Section {
    let codes = ["auto", "ko", "en", "ja", "zh"];
    let (wg, ws) = (w.clone(), w.clone());
    let mut language = chips(
        "언어",
        &["자동 (Windows 설정)", "한국어", "English", "日本語", "中文"],
        0,
        move || codes.iter().position(|c| *c == wg.text("Language", "auto")).map_or(0, |i| i as i32),
        move |i| {
            ws.set_text("Language", codes[i.clamp(0, 4) as usize]);
        },
    );
    language.detail = "인터페이스 표시 언어를 고릅니다. 바꾸면 열려 있는 화면에 바로 적용됩니다.".into();
    language.margin[3] = 6.0;
    let mut rows = vec![heading("언어"), language];
    let folder = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| format!("{}\\", d.display()))).unwrap_or_default();
    let version = env!("CARGO_PKG_VERSION");
    rows.push(heading("앱 정보"));
    rows.push(info("현재 버전", &format!("One TaskBar {version}")));
    rows.push(info("상세 버전", &format!("{version} · Rust")));
    rows.push(info("개발", "OneTaskBar contributors · MIT 라이선스"));
    rows.push(info("저장소", "github.com/Bundelldebug/OneTaskBar"));
    rows.push(info("설치 위치", &folder));
    rows.push(heading("업데이트"));
    rows.push(pref(w, "베타 버전 받기", "켜면 '업데이트 확인'이 베타(시험판) 릴리스도 찾습니다. 베타는 아직 다듬어지는 중일 수 있습니다", "BetaUpdates", false));
    rows.push(note("업데이트는 직접 확인할 때만 GitHub에 접속합니다. 자동으로 확인하거나 정보를 보내지 않습니다.", [15.0, 10.0, 15.0, 4.0]));
    let mut line = Block { muted: false, ..note("", [15.0, 2.0, 15.0, 4.0]) };
    let shown = answer.clone();
    line.text = Some(Rc::new(move || shown.get()));
    rows.push(line);
    let (wb, asker, reply) = (w.clone(), Rc::clone(ask), answer.clone());
    rows.push(buttons(
        &["업데이트 확인", "릴리스 페이지", "피드백 보내기"],
        move |button| match button {
            0 => {
                reply.reply(owner(&wb))(otb_i18n::t("GitHub 릴리스를 확인하는 중…"));
                asker.update(wb.flag("BetaUpdates", false), reply.reply(owner(&wb)));
            }
            1 => wb.act("releases", 0),
            _ => wb.act("feedback", wb.int("UIVersion", 95)),
        },
        [12.0, 2.0, 12.0, 12.0],
    ));
    let (asker, reply, wb) = (Rc::clone(ask), answer.clone(), w.clone());
    let mut install = buttons(&["업데이트 설치"], move |_| asker.install(reply.reply(owner(&wb))), [12.0, 2.0, 12.0, 12.0]);
    install.stretch = true;
    rows.push(install);
    rows.push(heading("이전 버전 정리"));
    if classic {
        rows.push(note("이전 C# 버전이 아직 설치되어 있습니다. 삭제해도 설정, 고정한 앱, 위젯 배치는 남습니다.", [15.0, 6.0, 15.0, 4.0]));
        let wa = w.clone();
        let mut remove = buttons(&["이전 C# 버전 삭제"], move |_| wa.act("remove-classic", 0), [12.0, 2.0, 12.0, 12.0]);
        remove.stretch = true;
        rows.push(remove);
    }
    Section::new("소프트웨어 정보", "settings", rows)
}

/// Moves every block marked `missing` onto one page under its own section's name, and drops headings left with nothing
/// under them.
fn gather(sections: &mut [Section]) -> Section {
    let mut gathered = vec![note("이 버전에서 아직 동작하지 않는 설정입니다. 바꾼 값은 저장되며, 기능이 구현되면 원래 위치로 돌아갑니다.", [17.0, 12.0, 17.0, 6.0])];
    for section in sections.iter_mut() {
        let (moved, mut kept): (Vec<Block>, Vec<Block>) = std::mem::take(&mut section.blocks).into_iter().partition(|b| b.missing);
        let mut i = kept.len();
        while i > 0 {
            i -= 1;
            if kept[i].kind == Kind::Heading && kept.get(i + 1).is_none_or(|n| n.kind == Kind::Heading) {
                kept.remove(i);
            }
        }
        section.blocks = kept;
        if !moved.is_empty() {
            gathered.push(heading(&section.name));
            gathered.extend(moved);
        }
    }
    Section::new("미구현 기능", "focus", gathered)
}

/// The pages in the C# window's order (each with its search words), and the "미구현 기능" page above the last while
/// anything is gathered there.
pub fn build_sections(w: &Writer, ask: &Rc<dyn Ask>, place_line: &Line, answer: &Line, classic: bool) -> Vec<Section> {
    let with = |mut s: Section, summary: &str, keywords: &str| {
        (s.summary, s.keywords) = (summary.to_owned(), keywords.to_owned());
        s
    };
    let mut sections = vec![
        with(crate::pages_a::desktop(w), "독 위치와 데스크톱 스타일", "독 작업표시줄 바탕화면 UI 버전 dock taskbar desktop theme ui version"),
        with(crate::pages_a::island(w), "Now Bar와 Dynamic Island", "나우바 다이나믹 아일랜드 아일랜드와 상단 상태 표시줄 상단바 라이브 액티비티 미디어 플레이어 디스코드 Claude 다운로드 방해 금지 스팀 now bar island dynamic topbar status bar live activity"),
        with(panels(w), "알림과 빠른 설정 패널", "알림 빠른 설정 트레이 패널 선택 notification quick settings tray"),
        with(launcher(w), "시작 화면, 검색과 앱 정리", "시작 검색 휴대폰 앱 폴더 start search phone link apps folder launcher"),
        with(widgets(w), "위젯 배치와 재질", "위젯 위젯배치 바탕화면 위젯 widget layout material"),
        with(media(w, ask, place_line), "미디어, 시계와 날씨", "미디어 음악 전체화면 유튜브 YouTube 고화질 커버 타이머 스톱워치 녹화 시계 날씨 도시 위치 media music fullscreen cover timer stopwatch recording clock weather city time zone location"),
        with(crate::pages_a::fluid(w), "유리, 색상과 빛", "플루이드 리퀴드 블러 흐림 투명 글로우 fluid glass blur transparency color glow"),
        with(crate::pages_a::motion(w), "전환과 움직임", "애니메이션 속도 플루이드 애니메이션 앱 실행 효과 블러 흐림 모션 충전 애니메이션 미디어 앱 전환 나우바 animation motion transition speed fluid"),
        with(crate::pages_a::display(w), "화면과 배경 프리셋", "화면 색 모드 배경 잠금화면 아이콘 상태 영역 display wallpaper lock screen preset"),
        with(hardware(w), "배터리와 장치", "하드웨어 배터리 표시 출력 와트 W 전력 외장 모니터 블루투스 버즈 Galaxy Buds hardware battery power device bluetooth monitor"),
        with(charge_sound(w), "알림음과 충전 효과", "소리 알림음 충전 sound audio charging battery"),
        with(recovery(w), "복구와 창 동작", "복구 초기화 관리자 창 recovery reset administrator window"),
        with(about(w, ask, answer, classic), "업데이트와 앱 정보", "정보 업데이트 언어 버전 about update language version"),
    ];
    let missing = gather(&mut sections);
    if missing.blocks.len() > 1 {
        let at = sections.len() - 1;
        sections.insert(at, missing);
    }
    sections
}

/// §5.1-2: the Fluid page's own speed (`FluidSpeedPercent`) folds into the one animation speed (`FluidMotionSpeed`), once
/// (a marker remembers it); the old key stays for the C++ and C# builds. True when it changed something.
pub fn migrate_fluid_speed(map: &mut Map<String, Value>) -> bool {
    const MARKER: &str = "FluidMotionSpeedMigrated";
    if map.get(MARKER).and_then(Value::as_bool) == Some(true) {
        return false;
    }
    map.insert(MARKER.into(), Value::Bool(true));
    let fluid = map.get("UIVersion").and_then(Value::as_f64).unwrap_or(85.0) >= 100.0;
    if fluid && let Some(legacy) = map.get("FluidSpeedPercent").and_then(Value::as_f64).filter(|v| v.is_finite()) {
        let current = map.get("FluidMotionSpeed").and_then(Value::as_f64).unwrap_or(100.0).clamp(50.0, 200.0);
        let merged = (current * legacy.clamp(50.0, 200.0) / 100.0).clamp(50.0, 200.0).round();
        map.insert("FluidMotionSpeed".into(), Value::from(merged));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fluid_speed_folds_in_once_and_keeps_the_old_key() {
        let mut map: Map<String, Value> = serde_json::from_str(r#"{"UIVersion":100,"FluidSpeedPercent":150,"FluidMotionSpeed":120,"Other":1}"#).unwrap();
        assert!(migrate_fluid_speed(&mut map));
        assert_eq!(map["FluidMotionSpeed"], Value::from(180.0));
        assert_eq!(map["FluidSpeedPercent"], Value::from(150));
        assert_eq!(map["Other"], Value::from(1));
        assert!(!migrate_fluid_speed(&mut map), "only once");
        let mut older: Map<String, Value> = serde_json::from_str(r#"{"UIVersion":95,"FluidSpeedPercent":150}"#).unwrap();
        assert!(migrate_fluid_speed(&mut older));
        assert!(!older.contains_key("FluidMotionSpeed"));
    }
}

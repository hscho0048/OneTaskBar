//! The pages Desktop, Fluid UI, Now Bar and Dynamic Island, Screen and Motion (`SettingsPages.cpp`, in the C# window's
//! words and order).

use std::rc::Rc;

use serde_json::Value;

use crate::dialogs::{PICTURES, monitors, pick_color, pick_file};
use crate::model::*;

fn owner(w: &Writer) -> isize {
    w.0.window.get()
}

/// MaterialSetting: the dock's or the Start menu's own colour, opacity and blur.
pub fn material_blocks(rows: &mut Vec<Block>, w: &Writer, dock: bool) {
    let name = if dock { "독 배경" } else { "시작 패널 배경" };
    let custom = if dock { "DockMaterialCustom" } else { "StartMaterialCustom" };
    let color = if dock { "DockMaterialColor" } else { "StartMaterialColor" };
    let opacity = if dock { "DockMaterialOpacity" } else { "StartMaterialOpacity" };
    let blur = if dock { "DockMaterialBlur" } else { "StartMaterialBlur" };
    let standard = if dock { "#FF52616D" } else { "#FF3D4854" };
    let on = {
        let w = w.clone();
        Rc::new(move || w.flag(custom, false)) as Flag
    };
    rows.push(pref(w, &format!("{name} 미세 조정"), if dock { "기본 재질의 색상·불투명도·블러를 조절합니다" } else { "시작 메뉴의 색상·불투명도·블러를 조절합니다" }, custom, false));
    let wp = w.clone();
    let mut pick = buttons(
        &["색상 선택"],
        move |_| {
            let value = pick_color(owner(&wp), &wp.text(color, standard));
            if !value.is_empty() {
                wp.set_text(color, &value);
            }
        },
        [15.0, 8.0, 15.0, 3.0],
    );
    (pick.enabled, pick.faded) = (Some(on.clone()), false);
    rows.push(pick);
    let mut first = pref_slider(w, &format!("{name} 불투명도"), "brightness", opacity, 30, 0, 100, 1, "%");
    (first.enabled, first.faded) = (Some(on.clone()), false);
    rows.push(first);
    let mut second = pref_slider(w, &format!("{name} 블러 강도"), "photo", blur, 16, 0, 40, 1, "");
    (second.enabled, second.faded) = (Some(on), false);
    rows.push(second);
    let wr = w.clone();
    rows.push(buttons(
        &["기본 재질로 되돌리기"],
        move |_| {
            wr.write(custom, |m| {
                m.insert(custom.into(), Value::Bool(false));
                m.insert(color.into(), Value::String(standard.into()));
                m.insert(opacity.into(), Value::from(30));
                m.insert(blur.into(), Value::from(16));
            });
        },
        [15.0, 3.0, 15.0, 12.0],
    ));
}

/// `CurrentDesktopStyle`: 0 custom, 1 Windows, 2 Mac, 3 Dex (the card index).
fn desktop_style(w: &Writer) -> i32 {
    let (island, top, duo, now_bar) = (w.flag("DynamicIsland", false), w.flag("TopStatusBar", false), w.flag("DuoStatusIcon", false), w.flag("ShowNowBar", true));
    if w.flag("DexDesktop", false) {
        return if top && !island && !duo && now_bar { 3 } else { 0 };
    }
    if !island && !top && !duo && now_bar {
        return 1;
    }
    if island && !top && duo && w.flag("LiquidGlass", false) && w.flag("Blur", true) && !now_bar {
        return 2;
    }
    0
}

pub fn desktop(w: &Writer) -> Section {
    let mut rows = vec![heading("데스크톱 스타일")];
    let mut style = Block::new(Kind::DesktopStyle);
    style.title = "데스크톱 스타일".into();
    style.detail = "각 스타일은 여러 설정을 한 번에 맞추는 프리셋입니다. 설정을 하나라도 따로 바꾸면 '커스텀 데스크톱'이 선택됩니다".into();
    let wg = w.clone();
    style.get = Some(Rc::new(move || desktop_style(&wg)));
    let ws = w.clone();
    style.set = Some(Rc::new(move |card| {
        let from = desktop_style(&ws) - 1;
        if card == 0 || from + 1 == card {
            return;
        }
        let style = card - 1;
        // ChooseDesktopStyle: Mac remembers the options it changes, and leaving it puts them back.
        ws.write("DesktopStyle", |m| {
            let flag = |m: &serde_json::Map<String, Value>, key: &str, fallback: bool| m.get(key).and_then(Value::as_bool).unwrap_or(fallback);
            m.insert("DynamicIsland".into(), Value::Bool(style == 1));
            m.insert("TopStatusBar".into(), Value::Bool(style == 2));
            m.insert("DexDesktop".into(), Value::Bool(style == 2));
            if style == 1 {
                if from != 1 || m.get("DesktopStyleBackup").and_then(Value::as_str).is_none_or(str::is_empty) {
                    let bit = |b: bool| if b { "1" } else { "0" };
                    let saved = format!("{},{},{}", bit(flag(m, "LiquidGlass", false)), bit(flag(m, "Blur", true)), bit(flag(m, "ShowNowBar", true)));
                    m.insert("DesktopStyleBackup".into(), Value::String(saved));
                }
                for (k, v) in [("LiquidGlass", true), ("Blur", true), ("ShowNowBar", false), ("DuoStatusIcon", true)] {
                    m.insert(k.into(), Value::Bool(v));
                }
                return;
            }
            m.insert("DuoStatusIcon".into(), Value::Bool(false));
            if from == 1 {
                let saved = m.get("DesktopStyleBackup").and_then(Value::as_str).unwrap_or_default().to_owned();
                let known = saved.len() == 5;
                m.insert("LiquidGlass".into(), Value::Bool(known && saved.as_bytes()[0] == b'1'));
                if known {
                    m.insert("Blur".into(), Value::Bool(saved.as_bytes()[2] == b'1'));
                }
            }
            m.insert("ShowNowBar".into(), Value::Bool(true));
            m.insert("DesktopStyleBackup".into(), Value::Null);
        });
    }));
    rows.push(style);

    rows.push(heading("작업표시줄 동작"));
    let (wa, wb) = (w.clone(), w.clone());
    rows.push(toggle("Windows 작업표시줄 대체", "기본 작업표시줄과 전환합니다", move || wa.state("replace"), move |v| wb.act("replace", v.into())));
    let (wa, wb) = (w.clone(), w.clone());
    rows.push(toggle("작업표시줄 자동 숨기기", "선택한 화면 가장자리에 커서를 대면 다시 표시합니다", move || wa.state("autohide"), move |v| wb.act("autohide", v.into())));
    rows.push(pref(w, "최대화 창을 작업표시줄 뒤까지 확장", "최대화한 앱이 화면 가장자리까지 채우고 작업표시줄이 그 위에 표시됩니다", "MaximizedBehindDock", false));
    rows.push(pref(w, "앱 드래그로 분할·팝업 열기", "독의 앱을 화면 가장자리로 끌면 분할, 중앙으로 끌면 팝업으로 엽니다. 독 안에서는 순서를 바꿉니다", "DockWindowDrop", true));
    rows.push(heading("로그인"));
    let (wa, wb) = (w.clone(), w.clone());
    rows.push(toggle("로그인 시 자동 시작", "현재 사용자 로그인 작업으로 지연 없이 실행합니다", move || wa.state("startup"), move |v| wb.act("startup", v.into())));

    rows.push(heading("작업표시줄 모양"));
    material_blocks(&mut rows, w, true);

    rows.push(heading("모니터와 크기"));
    rows.push(pref_chips(w, "작업표시줄 위치", &["왼쪽", "위쪽", "오른쪽", "아래쪽"], 4, "DockEdge", 3).with_detail("선택한 화면 가장자리에 작업표시줄을 배치합니다. Dex 스타일은 아래쪽에 표시합니다"));
    // DockDisplaySetting.
    let mut values = vec![String::new(), "@primary".to_owned()];
    let mut labels = vec![otb_i18n::t("모든 모니터"), otb_i18n::t("주 모니터만")];
    for (device, label) in monitors() {
        values.push(device);
        labels.push(label);
    }
    let saved = w.text("DockMonitor", "");
    if !values.contains(&saved) {
        labels.push(format!("{} · {saved}", otb_i18n::t("연결되지 않은 모니터")));
        values.push(saved);
    }
    rows.push(text_combo(w, "작업표시줄 표시 모니터", "DockMonitor", "", values, labels).with_detail("지정한 모니터가 연결되지 않으면 주 모니터에 표시합니다"));
    rows.push(pref(w, "보조 모니터에 열린 창만 표시", "주 모니터가 아닌 작업표시줄에는 고정 앱을 빼고 그 모니터에 열린 창만 표시합니다", "SecondaryDockOpenWindowsOnly", false));
    rows.push(pref_slider(w, "작업표시줄 크기", "desktops", "DockScalePercent", 100, 60, 140, 5, "%"));
    rows.push(heading("작업표시줄 배치"));
    rows.push(pref_slider(w, "작업표시줄 위·아래 여백", "desktops", "DockSpacing", 12, 0, 16, 1, "px").with_detail("작업표시줄과 화면 가장자리 사이, 그리고 작업표시줄과 창 사이의 빈 공간입니다. 기본값은 12px입니다"));
    rows.push(pref_slider(w, "작업표시줄 좌우 여백", "desktops", "DockEdgeGap", 12, 0, 40, 1, "px").with_detail("화면 왼쪽·오른쪽 끝과 작업표시줄 사이의 간격입니다. 기본값은 12px입니다"));
    rows.push(pref_slider(w, "윈도우 버튼과 앱 영역 간격", "desktops", "DockStartGap", 12, 0, 40, 1, "px").with_detail("왼쪽 윈도우(앱 목록) 버튼과 앱이 모여 있는 작업표시줄 사이의 간격입니다. 기본값은 12px입니다"));
    rows.push(pref(w, "앱 아이콘을 왼쪽에 배치", "작업표시줄의 시작 버튼과 앱 모음을 가운데 대신 왼쪽 끝에 맞춥니다", "DockAppsLeft", false));
    let wv = w.clone();
    rows.push(
        pref(w, "미디어 플레이어를 트레이 왼쪽에 붙이기", "앱 아이콘을 왼쪽에 배치했을 때만 적용됩니다. 미디어 플레이어를 상태 캡슐 안, 숨겨진 아이콘 버튼 왼쪽에 작게 넣습니다", "MediaBesideTray", false)
            .when(move || wv.flag("DockAppsLeft", false)),
    );
    rows.push(pref(w, "바탕화면 보기 버튼", "시계 오른쪽 끝의 얇은 영역을 누르면 모든 창을 최소화하고 바탕화면을 표시합니다. 다시 누르면 복원합니다", "ShowDesktopButton", false));
    rows.push(pref(w, "앱 목록 아이콘을 Windows 로고로", "아이콘만 Windows 로고로 바꿉니다. 누르면 열리는 화면은 그대로입니다. 색은 작업표시줄 색과 반대로 표시합니다", "StartIconWindows", false));
    rows.push(pref(w, "작업표시줄 윤곽선", "시작 버튼·앱 모음·상태 영역 조각마다 얇은 테두리를 그려 주변과 구분합니다", "DockOutline", false));
    rows.push(pref(w, "앱 클릭 시 창 미리보기", "창이 여러 개인 앱을 작업표시줄에서 누르면 창을 차례로 바꾸는 대신 창 미리보기를 엽니다", "ClickShowsPreview", true));
    rows.push(pref(
        w,
        "최대화한 창 모서리 둥글게",
        "최대화된 앱 창의 모서리를 윈도우 기본 둥근 모서리로 그립니다. 곡률은 윈도우가 정하며 일부 앱에서는 적용되지 않을 수 있습니다. 전체화면 창은 그대로 둡니다",
        "RoundMaximizedWindows",
        true,
    ));
    rows.push(heading("작업표시줄 버튼과 시계"));
    rows.push(pref(w, "검색 버튼 표시", "독 왼쪽의 검색 버튼을 표시합니다", "DockSearchButton", true));
    rows.push(pref(w, "다중 데스크톱 버튼 표시", "독 왼쪽의 데스크톱 전환 · 작업 보기 버튼을 표시합니다", "DockDesktopsButton", true));
    rows.push(pref_slider(w, "숨겨진 아이콘 패널 크기", "desktops", "TrayPanelPercent", 100, 50, 130, 5, "%"));
    let (wg, ws) = (w.clone(), w.clone());
    rows.push(
        combo("시계 표시", ["시간과 날짜", "시간만", "날짜만"].map(otb_i18n::t).to_vec(), move || wg.int("DockClockMode", 0).clamp(0, 2), move |v| {
            ws.set_int("DockClockMode", v);
        })
        .with_detail("전체 시간과 날짜는 마우스를 올리거나 알림창에서 볼 수 있습니다"),
    );
    rows.push(heading("위치와 배경"));
    rows.push(pref(w, "패널 색상을 작업표시줄과 맞추기", "빠른 설정·알림·시작 메뉴에 선택한 작업표시줄 색상을 사용합니다", "PanelsUseDockColor", false));
    let (wg, ws) = (w.clone(), w.clone());
    rows.push(toggle("작업표시줄 단색 배경", "하단 작업표시줄을 블러 없는 회색 단색으로 표시합니다", move || wg.flag("DockSolidBackground", false), move |v| {
        ws.write("DockBackgroundKind", |m| {
            m.insert("DockSolidBackground".into(), Value::Bool(v));
            m.insert("DockBackgroundKind".into(), Value::from(i32::from(v)));
        });
    }));
    let (wg, ws) = (w.clone(), w.clone());
    let mut background = chips(
        "작업표시줄 배경",
        &["기본 재질", "단색", "이미지", "아이콘만"],
        4,
        move || {
            let kind = wg.int("DockBackgroundKind", 0).clamp(0, 3);
            if kind == 0 && wg.flag("DockSolidBackground", false) { 1 } else { kind }
        },
        move |v| {
            ws.write("DockBackgroundKind", |m| {
                m.insert("DockBackgroundKind".into(), Value::from(v));
                m.insert("DockSolidBackground".into(), Value::Bool(v == 1));
            });
        },
    );
    background.margin[3] = 10.0;
    // The two buttons belong to the same C# panel as the chips above: no separator between them.
    background.extra = vec!["색상 선택".into(), "이미지 선택".into()];
    let we = w.clone();
    background.extra_set = Some(Rc::new(move |button| {
        let colour = button == 0;
        let picked = if colour { pick_color(owner(&we), &we.text("DockBackgroundColor", "#FFBAC1C7")) } else { pick_file(owner(&we), "작업표시줄 배경 이미지", PICTURES) };
        if picked.is_empty() {
            return;
        }
        let saved = we.write("DockBackgroundKind", |m| {
            m.insert((if colour { "DockBackgroundColor" } else { "DockBackgroundImage" }).into(), Value::String(picked.clone()));
            m.insert("DockBackgroundKind".into(), Value::from(if colour { 1 } else { 2 }));
            m.insert("DockSolidBackground".into(), Value::Bool(colour));
        });
        if saved && !colour {
            we.0.say(&file_name(&picked));
        }
    }));
    rows.push(background);
    Section::new("데스크톱", "desktops", rows)
}

pub fn fluid(w: &Writer) -> Section {
    let mut rows = vec![
        heading("뒤쪽 글로우"),
        note("유리 뒤에서 번지는 빛의 색입니다. 패널, 카드 테두리, 다이나믹 아일랜드, 전체화면 미디어에 함께 적용됩니다. '배경에 맞춤'은 바탕화면의 주요 색을 따라갑니다.", [17.0, 6.0, 17.0, 6.0]),
    ];
    let mut glow = Block::new(Kind::Glow);
    glow.options = ["주황", "분홍", "보라", "파랑", "초록", "없음", "직접 선택", "배경에 맞춤"].map(String::from).to_vec();
    let (wg, wt, ws) = (w.clone(), w.clone(), w.clone());
    glow.get = Some(Rc::new(move || {
        let v = wg.int("FluidGlow", 0);
        if (0..=7).contains(&v) { v } else { 0 }
    }));
    glow.text = Some(Rc::new(move || wt.text("FluidGlowColor", "#FFFF8A3D")));
    glow.set = Some(Rc::new(move |choice| {
        if choice == 6 {
            let value = pick_color(owner(&ws), &ws.text("FluidGlowColor", "#FFFF8A3D"));
            if value.is_empty() {
                return;
            }
            ws.write("FluidGlow", |m| {
                m.insert("FluidGlow".into(), Value::from(6));
                m.insert("FluidGlowColor".into(), Value::String(value));
            });
            return;
        }
        if ws.int("FluidGlow", 0) != choice {
            ws.set_int("FluidGlow", choice);
        }
    }));
    rows.push(glow);
    // §5.1-2: one speed for every animation (전환과 움직임 → 애니메이션 속도); the Fluid page's own slider folded into it.
    rows.push(heading("알림"));
    rows.push(pref(
        w,
        "알림 글로우를 앱 아이콘 색으로",
        "알림 팝업과 다이나믹 아일랜드 알림이 앱 아이콘의 주요 색으로 빛납니다. 끄면 위에서 고른 색을 씁니다. 글로우가 없음이면 적용되지 않습니다",
        "FluidIconGlow",
        true,
    ));
    let mut section = Section::new("플루이드 UI", "brightness", rows);
    let wv = w.clone();
    section.visible = Some(Rc::new(move || wv.int("UIVersion", 85) >= 100));
    section
}

pub fn island(w: &Writer) -> Section {
    let mut rows = vec![heading("다이나믹 아일랜드")];
    rows.push(pref(w, "다이나믹 아일랜드", "미디어·새 알림과 충전·음량·밝기를 표시합니다. 위쪽 작업표시줄에서는 화면 아래에 표시합니다", "DynamicIsland", false));
    let wv = w.clone();
    rows.push(pref(w, "스퀘어클 아일랜드", "아일랜드를 스퀘어클 모양과 움직임으로 바꿉니다. 다른 활동은 양옆의 괄호를 누르거나 휠을 돌려 넘깁니다", "SquircleIsland", false).when(move || wv.flag("DynamicIsland", false)));
    rows.push(heading("상단 상태 표시줄"));
    rows.push(pref(
        w,
        "상단 상태 표시줄",
        "Dex 스타일로 화면 위쪽에 시계·달력(왼쪽), 미디어·캡처·입력 언어·알림·빠른 설정(오른쪽)을 배치합니다. 다이나믹 아일랜드와 같은 두께의 위쪽 공간을 씁니다",
        "TopStatusBar",
        false,
    ));
    rows.push(pref(w, "전체화면 검은 띠", "브라우저·동영상 플레이어가 전체화면일 때 위쪽 안전 영역을 검게 채우고, 포인터를 올리면 상태 표시줄을 보여 줍니다. 게임에는 적용하지 않습니다", "FullscreenBand", true));
    rows.push(heading("Now Bar"));
    rows.push(pref(w, "Now Bar 표시", "작업표시줄 옆에 재생 중인 미디어, 타이머, 스톱워치, 화면 녹화를 표시합니다", "ShowNowBar", true));
    rows.push(note(
        "타이머와 스톱워치는 Windows 시계 앱에서 시작·일시정지하면 표시됩니다. 화면 녹화는 캡처 도구, Xbox Game Bar, OBS, ShareX가 녹화 파일을 만드는 동안 표시됩니다.",
        [17.0, 6.0, 17.0, 10.0],
    ));
    rows.push(choice(w, "미디어 플레이어 펼침 스타일", "큰 커버는 앨범 이미지를 위로 펼쳐 표시합니다", "NowBarLargeCover", false, "기본", "큰 커버"));
    rows.push(pref(w, "측면 미디어 세로 캡슐", "왼쪽·오른쪽 작업표시줄에서 커버와 재생 표시를 세로로 배치합니다", "NowBarSideCapsule", false));
    rows.push(heading("Now Bar 표시 방식"));
    rows.push(pref_chips(w, "여러 개일 때", &["옆으로 나란히", "한 칸에서 전환"], 2, "NowBarStack", 0));
    rows.push(note(
        "옆으로 나란히는 공간이 있는 만큼 옆에 이어 표시합니다. 한 칸에서 전환은 갤럭시처럼 한 자리에 하나씩 보여 주고, 위아래로 끌거나 마우스 휠로 넘깁니다. 새 항목이 생기면 그 항목으로 넘어갑니다.",
        [17.0, 2.0, 17.0, 10.0],
    ));
    let side = |w: &Writer| {
        let w = w.clone();
        move || w.int("NowBarStack", 0) == 0
    };
    rows.push(pref_chips(w, "Now Bar 모양", &["공간이 모자랄 때 원형", "항상 원형"], 2, "NowBarRound", 0).when(side(w)).with_detail("원형으로 줄어들 때도 아래에서 고른 항목 하나는 펼쳐 둡니다"));
    rows.push(
        pref_chips(w, "우선 펼칠 Now Bar", &["맨 왼쪽", "가운데", "맨 오른쪽"], 3, "NowBarOpen", 0)
            .when(side(w))
            .with_detail("가운데는 화면 가운데에 오는 항목을 펼칩니다. 왼쪽 작업 표시줄이 길어 가운데에 닿지 못하면 맨 왼쪽 항목을 펼칩니다"),
    );
    rows.push(pref_slider(w, "미디어 플레이어 너비", "media", "NowBarMediaWidth", 220, 160, 360, 10, "px").with_detail("접힌 미디어 플레이어의 너비를 고정합니다. 제목이 길면 흘러가며 표시됩니다"));
    rows.push(pref(w, "나우바 윤곽선", "미디어 플레이어와 다른 나우바 항목 가장자리에 얇은 윤곽선을 그립니다", "NowBarOutline", true));
    rows.push(heading("테스트"));
    rows.push(pref_slider(w, "테스트용 더미 Now Bar", "notification", "NowBarDummy", 0, 0, 10, 1, "개"));
    rows.push(pref(w, "더미 미디어 플레이어", "재생 중인 미디어가 없을 때 테스트용 미디어 플레이어를 띄웁니다", "NowBarDummyMedia", false));
    rows.push(note(
        "다운로드·디스코드 통화·Claude·스팀·마이크·휴대폰 통화·집중 모드·충전·버즈·방해 금지 순서로 가짜 항목을 띄웁니다. 같은 종류의 실제 항목이 있으면 그 종류는 건너뜁니다. 펼쳤을 때의 버튼은 실제로 동작하지 않습니다.",
        [17.0, 2.0, 17.0, 10.0],
    ));
    rows.push(heading("Now Bar 항목"));
    for (title, detail, key) in [
        ("디스코드 통화 중", "디스코드가 마이크를 쓰는 동안 통화 시간을 표시합니다", "LiveCall"),
        ("Claude 답변 중", "Claude 데스크톱 앱이 답을 쓰는 동안 채팅 이름과 생각한 시간을 표시합니다", "LiveClaude"),
        ("다운로드와 파일 복사", "웨일·크롬·엣지의 다운로드와 파일 탐색기의 복사 진행률을 표시합니다", "LiveTransfer"),
        ("마이크·카메라 사용 중", "마이크나 카메라를 쓰는 앱을 표시합니다", "LivePrivacy"),
        ("충전 시작", "충전기를 연결하면 잠깐 배터리와 완충까지 남은 시간을 표시합니다", "LiveCharging"),
        ("블루투스 기기 연결", "이어폰, 마우스, 키보드 등 블루투스 기기가 연결되면 잠깐 이름과 배터리를 표시합니다", "LiveBuds"),
        ("방해 금지", "방해 금지가 켜져 있는 동안 표시하고, 눌러서 바로 끌 수 있습니다", "LiveQuiet"),
        ("휴대폰과 연결 통화", "휴대폰과 연결로 PC에서 통화하는 동안 통화 시간을 표시합니다", "LivePhone"),
        ("스팀 다운로드", "스팀이 게임을 받거나 업데이트하는 동안 진행률과 속도를 표시합니다", "LiveSteam"),
    ] {
        rows.push(pref(w, title, detail, key, true));
    }
    rows.push(note("집중 세션은 작업표시줄 오른쪽 상태 캡슐(시계 쪽)을 마우스 오른쪽 버튼으로 눌러 시작합니다.", [17.0, 2.0, 17.0, 10.0]));
    Section::new("Now Bar와 Dynamic Island", "notification", rows)
}

pub fn display(w: &Writer) -> Section {
    let modes = ["Windows 따르기", "라이트", "다크"];
    let mut rows = vec![heading("색 모드"), pref_chips(w, "One TaskBar 색 모드", &modes, 3, "UITheme", 0)];
    rows.push(pref(w, "작업표시줄 색 모드 분리", "독의 색 모드를 패널·시작 메뉴와 다르게 설정합니다", "SeparateDockTheme", false));
    let wv = w.clone();
    rows.push(pref_chips(w, "작업표시줄 색 모드", &modes, 3, "DockTheme", 0).when(move || wv.flag("SeparateDockTheme", false)));
    rows.push(heading("블러와 유리 효과"));
    rows.push(pref(w, "동적 블러", "배경의 창과 화면 색을 캡슐에 반영합니다", "Blur", true));
    let glass = |w: &Writer| {
        let w = w.clone();
        move || w.int("UIVersion", 85) >= 95
    };
    rows.push(
        pref(w, "리퀴드 글래스", "실시간 블러에 채도를 더하고 틴트를 얇게 해 배경이 더 투명하게 비치는 재질입니다. UI 9.5와 동적 블러가 켜져 있어야 하며 기본은 꺼짐입니다", "LiquidGlass", false)
            .when(glass(w)),
    );
    rows.push(
        pref(
            w,
            "리퀴드 글래스 굴절",
            "패널과 알림 팝업의 가장자리에서 뒤 화면이 휘어 보이게 합니다. 창이 뜨는 순간의 가장자리를 한 번 읽어 그리며, 독과 Now Bar는 제외됩니다. 리퀴드 글래스가 켜져 있어야 하고 기본은 꺼짐입니다",
            "LiquidRefraction",
            false,
        )
        .when(glass(w)),
    );
    rows.push(heading("앱 아이콘"));
    rows.push(pref(w, "스퀘어클 앱 아이콘", "독·시작·앱·검색에 적용합니다. 이미 스퀘어클인 아이콘은 유지합니다", "SquircleIcons", false));
    let wa = w.clone();
    rows.push(buttons(&["아이콘 편집기"], move |_| wa.act("icon-editor", 0), [15.0, 4.0, 15.0, 12.0]));
    rows.push(heading("상태 영역"));
    rows.push(pref(w, "듀오 스타일 상태 아이콘", "배터리 원 게이지 · Wi-Fi · 음량 네 점을 하나로 표시합니다", "DuoStatusIcon", false));
    // StatusItemsSetting: the choices, at most four, in the order chosen.
    let mut expander = Block { title: "상태 영역 바로가기".into(), ..Block::new(Kind::Expander) };
    expander.children.push(note("시계 옆에 최대 4개를 추가합니다. 선택한 순서로 표시됩니다.", [0.0, 8.0, 0.0, 0.0]));
    for (key, title) in [
        ("bluetooth", "블루투스"),
        ("buds", "Galaxy Buds"),
        ("calendar", "달력"),
        ("capture", "화면 캡처"),
        ("manager", "작업 관리자"),
        ("settings", "One TaskBar 설정"),
        ("touch-keyboard", "터치 키보드"),
        ("cast", "캐스트"),
        ("desktop", "바탕화면 보기"),
    ] {
        let (wg, ws) = (w.clone(), w.clone());
        expander.children.push(toggle(title, "", move || wg.list("DockStatusItems").iter().any(|k| k == key), move |on| {
            let mut keys = ws.list("DockStatusItems");
            keys.retain(|k| k != key);
            if on {
                if keys.len() >= 4 {
                    keys.remove(0);
                }
                keys.push(key.to_owned());
            }
            ws.set_list("DockStatusItems", &keys);
        }));
    }
    rows.push(expander);
    rows.push(heading("수치와 실행 표시"));
    rows.push(pref(w, "밝기·음량 수치 표시", "조절바 끝에 현재 값을 표시합니다", "SliderValueNumbers", false));
    rows.push(pref(w, "호버 확대", "마우스를 올린 앱 아이콘과 시작 버튼을 확대합니다", "Hover", true));
    rows.push(pref(w, "실행 중인 앱 표시", "아이콘 아래에 실행 상태를 표시합니다", "RunningDots", true));
    rows.push(pref(w, "시계 초 표시", "상태 캡슐 시계에 초를 표시합니다", "Seconds", true));
    rows.push(heading("배경"));
    let mut wallpaper = Block { title: "배경 프리셋".into(), detail: "바탕화면과 잠금화면 사진을 한 쌍으로 저장해 두었다가 한 번에 적용합니다".into(), ..Block::new(Kind::Wallpaper) };
    wallpaper.options = ["바탕화면 선택", "현재 바탕화면 가져오기", "잠금화면 선택", "프리셋 적용", "프리셋 지우기"].map(String::from).to_vec();
    let (wt, ws) = (w.clone(), w.clone());
    wallpaper.text = Some(Rc::new(move || format!("{}|{}", wt.text("PresetDesktopWallpaper", ""), wt.text("PresetLockScreen", ""))));
    wallpaper.set = Some(Rc::new(move |button| match button {
        0 | 2 => {
            let file = pick_file(owner(&ws), if button == 0 { "바탕화면 사진" } else { "잠금화면 사진" }, PICTURES);
            if !file.is_empty() {
                ws.set_text(if button == 0 { "PresetDesktopWallpaper" } else { "PresetLockScreen" }, &file);
            }
        }
        1 => match current_wallpaper() {
            Some(file) => {
                ws.set_text("PresetDesktopWallpaper", &file);
            }
            None => ws.0.say(&otb_i18n::t("현재 바탕화면 파일을 찾지 못했습니다")),
        },
        3 => ws.act("wallpaper-apply", 0),
        _ => {
            ws.write("PresetDesktopWallpaper", |m| {
                m.insert("PresetDesktopWallpaper".into(), Value::Null);
                m.insert("PresetLockScreen".into(), Value::Null);
            });
        }
    }));
    rows.push(wallpaper);
    Section::new("화면", "brightness", rows)
}

/// The desktop picture's file, when there is one.
fn current_wallpaper() -> Option<String> {
    use windows::Win32::UI::WindowsAndMessaging::{SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW};
    let mut file = [0u16; 260];
    // SAFETY: the setting is written into the local buffer of the stated size.
    unsafe { SystemParametersInfoW(SPI_GETDESKWALLPAPER, file.len() as u32, Some(file.as_mut_ptr().cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)) }.ok()?;
    let end = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    let path = String::from_utf16_lossy(&file[..end]);
    std::path::Path::new(&path).exists().then_some(path)
}

pub fn motion(w: &Writer) -> Section {
    let mut rows = vec![heading("화면 전환"), pref(w, "부드러운 전환", "패널 열기와 닫기 애니메이션을 사용합니다", "Animations", true)];
    rows.push(
        pref_slider(w, "애니메이션 속도", "motion", "FluidMotionSpeed", 100, 50, 200, 10, "%")
            .with_detail("시작·검색·빠른 설정 패널, 앱 실행 효과, Now Bar, 알림 팝업 등 앱의 모든 애니메이션 빠르기입니다. 100%가 기본이고 높을수록 빠릅니다"),
    );
    rows.push(heading("충전 효과"));
    rows.push(pref(w, "충전 애니메이션", "연결할 때 배터리 아이콘이 커졌다가 돌아옵니다", "ChargeAnimation", true));
    let wa = w.clone();
    rows.push(Block { title: "충전 효과 미리 보기".into(), set: Some(Rc::new(move |_| wa.act("charge-preview", 0))), ..Block::new(Kind::Charge) });
    rows.push(heading("플루이드 애니메이션"));
    rows.push(pref_chips(w, "플루이드 애니메이션", &["UI 따라가기", "항상 켜기", "항상 끄기"], 3, "FluidMotion", 0));
    rows.push(note(
        "패널이 링에서 펼쳐지는 효과, 요소가 차례로 나타나는 효과, 앱 등장 효과 같은 플루이드 전용 움직임입니다. 항상 끄기는 플루이드 UI에서도 일반 열기·닫기를 쓰고, 항상 켜기는 이전 UI에서도 이 움직임을 씁니다.",
        [17.0, 2.0, 17.0, 10.0],
    ));
    rows.push(pref(w, "앱 실행 효과의 배경 흐림", "앱을 켤 때 펼쳐지는 유리 판 뒤를 흐리게 합니다. 끄면 흐림 없이 색 판만 보입니다", "LaunchBloomBlur", true));
    rows.push(pref(w, "창 최소화 지니 효과", "Windows 작업표시줄을 대체하는 동안 창을 최소화하면 독의 앱 아이콘으로 빨려 들어가고, 독이나 Alt+Tab으로 다시 열면 거기서 나옵니다. Windows의 애니메이션 효과가 꺼져 있으면 쓰지 않습니다", "MinimizeGenie", true));
    rows.push(heading("Now Bar와 미디어"));
    rows.push(pref(w, "미디어 앱 전환 애니메이션", "재생 앱을 최소화하거나 복원할 때 미디어 캡슐로 연결합니다", "MediaWindowAnimation", true));
    rows.push(choice(w, "미디어 앱 전환 애니메이션 목적지", "다이나믹 아일랜드가 켜져 있을 때 창이 들어가고 나오는 자리를 고릅니다. 꺼져 있으면 나우바로 갑니다", "MediaFlightToIsland", true, "나우바", "다이나믹 아일랜드"));
    rows.push(
        pref_slider(w, "애니메이션 전환 시간", "motion", "ChargeTransitionMs", 1000, 200, 2000, 100, "ms").with_detail("충전기를 뽑았을 때 번개가 사라지고 숫자가 가운데로 오는 데 걸리는 시간입니다"),
    );
    Section::new("전환과 움직임", "motion", rows)
}

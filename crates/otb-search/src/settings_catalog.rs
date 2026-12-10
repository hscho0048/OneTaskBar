//! Pure-Rust built-in Windows Settings, Control Panel, and MMC search catalog (`native/src/search/SettingsCatalog.cpp`).

use std::sync::OnceLock;

use crate::search_text::{FoldedTarget, PreparedQuery, matches};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchSettingAction {
    AppSettings,
    Uri(&'static str),
    ControlCommand {
        executable: &'static str,
        arguments: &'static str,
    },
    SystemMmc {
        msc_file: &'static str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchSettingSpec {
    pub name: &'static str,
    pub keywords: &'static str,
    pub icon: &'static str,
    pub action: SearchSettingAction,
}

impl SearchSettingSpec {
    #[inline]
    pub fn is_app_settings(&self) -> bool {
        matches!(self.action, SearchSettingAction::AppSettings)
    }

    pub fn matches_query(&self, query: &str) -> bool {
        matches(&format!("{} {}", self.name, self.keywords), query)
    }
}

const fn simple(name: &'static str, keywords: &'static str, icon: &'static str, uri: &'static str) -> SearchSettingSpec {
    SearchSettingSpec {
        name,
        keywords,
        icon,
        action: SearchSettingAction::Uri(uri),
    }
}

const fn command(
    name: &'static str,
    keywords: &'static str,
    icon: &'static str,
    executable: &'static str,
    arguments: &'static str,
) -> SearchSettingSpec {
    SearchSettingSpec {
        name,
        keywords,
        icon,
        action: SearchSettingAction::ControlCommand {
            executable,
            arguments,
        },
    }
}

const fn console(name: &'static str, keywords: &'static str, icon: &'static str, msc_file: &'static str) -> SearchSettingSpec {
    SearchSettingSpec {
        name,
        keywords,
        icon,
        action: SearchSettingAction::SystemMmc { msc_file },
    }
}

pub static SEARCH_SETTINGS: &[SearchSettingSpec] = &[
    simple("알림", "notification 방해금지 집중", "focus", "ms-settings:notifications"),
    simple("디스플레이", "밝기 화면 해상도 배율 display brightness", "window", "ms-settings:display"),
    simple("소리", "음량 음소거 volume sound 오디오", "volume", "ms-settings:sound"),
    simple("화면 꾸미기", "배경 테마 색상 wallpaper theme", "window", "ms-settings:personalization"),
    simple("성능 및 전원", "배터리 power battery 절전", "battery", "ms-settings:powersleep"),
    simple("Wi-Fi", "와이파이 인터넷 무선 네트워크 network", "wifi", "ms-settings:network-wifi"),
    simple("블루투스", "bluetooth 기기 연결 장치", "bluetooth", "ms-settings:bluetooth"),
    simple("앱", "프로그램 application 설치 제거", "apps", "ms-settings:appsfeatures"),
    simple("키보드", "keyboard 입력 언어 터치", "window", "ms-settings:typing"),
    SearchSettingSpec {
        name: "One TaskBar 설정",
        keywords: "런처 독 시작 검색",
        icon: "home",
        action: SearchSettingAction::AppSettings,
    },
    simple("고급 디스플레이", "새로 고침 빈도 주사율 모니터 refresh rate HDR Windows 설정 settings", "window", "ms-settings:display-advanced"),
    simple("야간 모드", "블루라이트 night light 색온도 Windows 설정 settings", "brightness", "ms-settings:nightlight"),
    simple("저장소", "디스크 공간 임시 파일 정리 storage sense Windows 설정 settings", "folder", "ms-settings:storagesense"),
    simple("클립보드", "복사 붙여넣기 기록 동기화 clipboard history Windows 설정 settings", "window", "ms-settings:clipboard"),
    simple("시스템 정보", "PC 사양 컴퓨터 이름 RAM 프로세서 about device specs Windows 설정 settings", "window", "ms-settings:about"),
    simple("멀티태스킹", "창 맞춤 스냅 가상 데스크톱 multitasking snap Windows 설정 settings", "window", "ms-settings:multitasking"),
    simple("기본 앱", "파일 연결 브라우저 default apps 확장자 Windows 설정 settings", "apps", "ms-settings:defaultapps"),
    simple("시작 프로그램", "로그인 자동 시작 startup apps 부팅 Windows 설정 settings", "apps", "ms-settings:startupapps"),
    simple("선택적 기능", "Windows 기능 optional features 언어 팩 Windows 설정 settings", "apps", "ms-settings:optionalfeatures"),
    simple("이더넷", "유선랜 인터넷 Ethernet IP DNS Windows 설정 settings", "ethernet", "ms-settings:network-ethernet"),
    simple("VPN", "가상 사설망 네트워크 vpn Windows 설정 settings", "wifi", "ms-settings:network-vpn"),
    simple("프록시", "인터넷 proxy 서버 Windows 설정 settings", "wifi", "ms-settings:network-proxy"),
    simple("모바일 핫스팟", "인터넷 공유 테더링 mobile hotspot Windows 설정 settings", "wifi", "ms-settings:network-mobilehotspot"),
    simple("비행기 모드", "무선 airplane mode Windows 설정 settings", "wifi", "ms-settings:network-airplanemode"),
    simple("프린터 및 스캐너", "인쇄 printer scanner 장치 추가 Windows 설정 settings", "window", "ms-settings:printers"),
    simple("마우스", "커서 포인터 mouse 스크롤 Windows 설정 settings", "mouse", "ms-settings:mousetouchpad"),
    simple("터치패드", "트랙패드 제스처 touchpad trackpad Windows 설정 settings", "mouse", "ms-settings:devices-touchpad"),
    simple("배경 화면", "바탕화면 사진 wallpaper background Windows 설정 settings", "window", "ms-settings:personalization-background"),
    simple("색 및 테마 모드", "강조 색상 다크 라이트 color dark light Windows 설정 settings", "window", "ms-settings:colors"),
    simple("잠금 화면", "잠금화면 lock screen 배경 Windows 설정 settings", "window", "ms-settings:lockscreen"),
    simple("Windows 작업표시줄", "taskbar 작업 표시줄 정렬 숨기기 Windows 설정 settings", "window", "ms-settings:taskbar"),
    simple("Windows 시작 메뉴", "start 추천 항목 시작 화면 Windows 설정 settings", "apps", "ms-settings:personalization-start"),
    simple("테마", "테마 바탕화면 theme 소리 Windows 설정 settings", "window", "ms-settings:themes"),
    simple("사용자 정보", "계정 사진 프로필 account your info Windows 설정 settings", "window", "ms-settings:yourinfo"),
    simple("로그인 옵션", "암호 PIN 지문 얼굴 Windows Hello sign in Windows 설정 settings", "window", "ms-settings:signinoptions"),
    simple("다른 사용자", "계정 추가 가족 other users Windows 설정 settings", "window", "ms-settings:otherusers"),
    simple("날짜 및 시간", "시계 시간대 date time timezone Windows 설정 settings", "window", "ms-settings:dateandtime"),
    simple("언어 및 지역", "한국어 영어 language region 키보드 언어 Windows 설정 settings", "keyboard", "ms-settings:regionlanguage"),
    simple("접근성 디스플레이", "텍스트 크기 애니메이션 접근성 accessibility Windows 설정 settings", "window", "ms-settings:easeofaccess-display"),
    simple("돋보기", "화면 확대 magnifier zoom Windows 설정 settings", "search", "ms-settings:easeofaccess-magnifier"),
    simple("내레이터", "화면 읽기 narrator 스크린 리더 Windows 설정 settings", "volume", "ms-settings:easeofaccess-narrator"),
    simple("접근성 키보드", "고정키 필터키 화상 키보드 sticky filter keys Windows 설정 settings", "keyboard", "ms-settings:easeofaccess-keyboard"),
    simple("대비 테마", "고대비 high contrast 접근성 Windows 설정 settings", "window", "ms-settings:easeofaccess-highcontrast"),
    simple("위치 권한", "위치 정보 location 개인정보 privacy Windows 설정 settings", "window", "ms-settings:privacy-location"),
    simple("카메라 권한", "웹캠 webcam camera 개인정보 privacy Windows 설정 settings", "window", "ms-settings:privacy-webcam"),
    simple("마이크 권한", "녹음 microphone 개인정보 privacy Windows 설정 settings", "volume", "ms-settings:privacy-microphone"),
    simple("Windows 보안", "백신 Defender 바이러스 방화벽 security Windows 설정 settings", "window", "ms-settings:windowsdefender"),
    simple("Windows 업데이트", "업데이트 update 보안 패치 Windows 설정 settings", "window", "ms-settings:windowsupdate"),
    simple("복구", "PC 초기화 고급 시작 recovery reset Windows 설정 settings", "window", "ms-settings:recovery"),
    simple("정품 인증", "제품 키 라이선스 activation license Windows 설정 settings", "window", "ms-settings:activation"),
    simple("문제 해결", "troubleshoot 진단 복구 도구 Windows 설정 settings", "settings", "ms-settings:troubleshoot"),
    console("하드 디스크 파티션 만들기 및 포맷", "디스크 관리 파티션 관리 하드디스크 볼륨 축소 확장 disk management partition diskmgmt 제어판 control panel", "folder", "diskmgmt.msc"),
    command("덮개를 닫을 때의 작동 설정", "노트북 덮개 닫기 전원 단추 lid close closing laptop power button 제어판 control panel", "battery", "control.exe", "/name Microsoft.PowerOptions /page pageGlobalSettings"),
    command("전원 옵션", "전원 관리 옵션 전력 절전 power options plans 제어판 control panel", "battery", "control.exe", "/name Microsoft.PowerOptions"),
    command("전원 관리 옵션 편집", "절전 모드 시간 디스플레이 끄기 plan settings 제어판 control panel", "battery", "control.exe", "/name Microsoft.PowerOptions /page pagePlanSettings"),
    command("프로그램 및 기능", "프로그램 제거 삭제 변경 uninstall programs features 제어판 control panel", "apps", "control.exe", "/name Microsoft.ProgramsAndFeatures"),
    command("Windows 기능 켜기/끄기", "Hyper-V 가상화 WSL Windows features 제어판 control panel", "apps", "optionalfeatures.exe", ""),
    command("네트워크 연결", "어댑터 설정 변경 IP DNS 속성 ncpa network adapter connections 제어판 control panel", "wifi", "control.exe", "ncpa.cpl"),
    command("네트워크 및 공유 센터", "네트워크 상태 공유 설정 network sharing center 제어판 control panel", "wifi", "control.exe", "/name Microsoft.NetworkAndSharingCenter"),
    command("소리 제어판", "재생 녹음 출력 입력 장치 사운드 속성 mmsys sound 제어판 control panel", "volume", "control.exe", "mmsys.cpl"),
    command("마우스 속성", "포인터 단추 휠 속도 mouse properties 제어판 control panel", "mouse", "control.exe", "/name Microsoft.Mouse"),
    command("키보드 속성", "반복 속도 지연 keyboard properties 제어판 control panel", "keyboard", "control.exe", "/name Microsoft.Keyboard"),
    command("날짜 및 시간 제어판", "인터넷 시간 동기화 date time clock 제어판 control panel", "window", "control.exe", "/name Microsoft.DateAndTime"),
    command("국가 또는 지역", "날짜 시간 형식 로캘 유니코드 region locale 제어판 control panel", "keyboard", "control.exe", "/name Microsoft.RegionAndLanguage"),
    command("사용자 계정", "계정 유형 관리자 암호 UAC user accounts 제어판 control panel", "window", "control.exe", "/name Microsoft.UserAccounts"),
    command("자격 증명 관리자", "저장된 암호 credential manager 제어판 control panel", "window", "control.exe", "/name Microsoft.CredentialManager"),
    command("글꼴", "글꼴 설치 삭제 font fonts 제어판 control panel", "window", "control.exe", "/name Microsoft.Fonts"),
    command("파일 탐색기 옵션", "폴더 옵션 숨김 파일 확장명 표시 file explorer folder options 제어판 control panel", "folder", "control.exe", "/name Microsoft.FolderOptions"),
    command("인덱싱 옵션", "검색 색인 index indexing options 제어판 control panel", "search", "control.exe", "/name Microsoft.IndexingOptions"),
    command("인터넷 옵션", "브라우저 보안 연결 internet options 제어판 control panel", "wifi", "control.exe", "/name Microsoft.InternetOptions"),
    command("저장소 공간", "저장소 풀 드라이브 storage spaces 제어판 control panel", "folder", "control.exe", "/name Microsoft.StorageSpaces"),
    command("파일 히스토리", "파일 백업 이전 버전 file history backup 제어판 control panel", "folder", "control.exe", "/name Microsoft.FileHistory"),
    command("고급 시스템 설정", "성능 환경 변수 사용자 프로필 시작 및 복구 sysdm environment variables advanced system 제어판 control panel", "window", "control.exe", "sysdm.cpl,,3"),
    console("장치 관리자", "드라이버 하드웨어 장치 device manager devmgmt 제어판 control panel", "settings", "devmgmt.msc"),
    console("컴퓨터 관리", "로컬 사용자 디스크 관리 computer management compmgmt 제어판 control panel", "window", "compmgmt.msc"),
    console("서비스", "Windows 서비스 자동 시작 services 제어판 control panel", "settings", "services.msc"),
    console("이벤트 뷰어", "Windows 로그 오류 기록 event viewer eventvwr 제어판 control panel", "window", "eventvwr.msc"),
    console("작업 스케줄러", "예약 작업 자동 실행 task scheduler taskschd 제어판 control panel", "window", "taskschd.msc"),
    console("성능 모니터", "시스템 모니터 리소스 performance monitor perfmon 제어판 control panel", "window", "perfmon.msc"),
    console("고급 보안이 포함된 Windows 방화벽", "방화벽 인바운드 아웃바운드 규칙 firewall 제어판 control panel", "window", "wf.msc"),
];

static PREFOLDED_SETTINGS: OnceLock<Vec<FoldedTarget>> = OnceLock::new();

fn prefolded_targets() -> &'static [FoldedTarget] {
    PREFOLDED_SETTINGS.get_or_init(|| {
        SEARCH_SETTINGS
            .iter()
            .map(|spec| FoldedTarget::from_text(&format!("{} {}", spec.name, spec.keywords)))
            .collect()
    })
}

pub fn match_settings(query: &str, limit: usize) -> Vec<&'static SearchSettingSpec> {
    let prepared = PreparedQuery::new(query);
    if prepared.is_empty() {
        return Vec::new();
    }
    let targets = prefolded_targets();
    SEARCH_SETTINGS
        .iter()
        .zip(targets.iter())
        .filter(|(_, target)| prepared.matches_target(target))
        .map(|(spec, _)| spec)
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_catalog_matches_korean_and_chosung_queries() {
        let bt = match_settings("ㅂㄹㅌㅅ", 10);
        assert!(bt.iter().any(|s| s.name == "블루투스"));
        let app_cfg = match_settings("One TaskBar", 10);
        assert!(app_cfg.iter().any(|s| s.is_app_settings()));
    }
}

//! Compile-time `phf` translation tables + `aho-corasick` phrase composition for OneTaskBar.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use otb_core::Settings;
use otb_core::text::{from_wide_slice, to_wide_null};
use parking_lot::RwLock;
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Globalization::{ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetUserDefaultUILanguage};
use windows::Win32::System::SystemServices::{LANG_CHINESE, LANG_JAPANESE, LANG_KOREAN};
use windows::core::PCWSTR;

include!(concat!(env!("OUT_DIR"), "/i18n_tables.rs"));

const MAX_CACHE_ENTRIES: usize = 4096;
const COUNTERS: [&str; 3] = ["시간", "분", "개"];

static AC: LazyLock<AhoCorasick> = LazyLock::new(|| {
    AhoCorasickBuilder::new()
        .match_kind(MatchKind::LeftmostLongest)
        .build(PIECES)
        .expect("valid i18n piece table")
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Language {
    Korean = 0,
    English = 1,
    Japanese = 2,
    Chinese = 3,
}

impl Language {
    pub fn from_code(code: &str) -> Self {
        match code {
            "ko" => Self::Korean,
            "en" => Self::English,
            "ja" => Self::Japanese,
            "zh" => Self::Chinese,
            _ => Self::from_system_ui(),
        }
    }

    pub fn from_system_ui() -> Self {
        // SAFETY: `GetUserDefaultUILanguage` takes no pointers and returns a Win32 LANGID.
        let lang_id = unsafe { GetUserDefaultUILanguage() };
        let primary = (lang_id & 0x03FF) as u32;
        match primary {
            LANG_KOREAN => Self::Korean,
            LANG_JAPANESE => Self::Japanese,
            LANG_CHINESE => Self::Chinese,
            _ => Self::English,
        }
    }

    pub const fn bcp47(self) -> &'static str {
        match self {
            Self::Korean => "ko-KR",
            Self::English => "en-US",
            Self::Japanese => "ja-JP",
            Self::Chinese => "zh-CN",
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::English,
            2 => Self::Japanese,
            3 => Self::Chinese,
            _ => Self::Korean,
        }
    }
}

struct CacheState {
    lang: Language,
    joined: HashMap<String, String>,
}

static ACTIVE_LANG: AtomicU8 = AtomicU8::new(Language::Korean as u8);
static CACHE: LazyLock<RwLock<CacheState>> = LazyLock::new(|| {
    RwLock::new(CacheState {
        lang: Language::Korean,
        joined: HashMap::new(),
    })
});

pub fn reload(settings: &Settings) {
    set_language(Language::from_code(settings.language_code()));
}

pub fn set_language(lang: Language) {
    let mut cache = CACHE.write();
    if cache.lang == lang {
        return;
    }
    cache.lang = lang;
    cache.joined.clear();
    ACTIVE_LANG.store(lang as u8, Ordering::Release);
}

#[inline]
pub fn current_language() -> Language {
    Language::from_u8(ACTIVE_LANG.load(Ordering::Acquire))
}

#[inline]
pub fn is_korean() -> bool {
    current_language() == Language::Korean
}

#[inline]
pub fn which() -> u8 {
    ACTIVE_LANG.load(Ordering::Acquire)
}

pub fn locale_name() -> Option<&'static str> {
    let lang = current_language();
    if lang == Language::Korean {
        None
    } else {
        Some(lang.bcp47())
    }
}

#[inline]
pub fn has_hangul(text: &str) -> bool {
    text.chars().any(is_hangul_syllable)
}

#[inline]
fn is_hangul_syllable(c: char) -> bool {
    ('\u{AC00}'..='\u{D7A3}').contains(&c)
}

fn lookup_exact(lang: Language, korean: &str) -> Option<&'static str> {
    match lang {
        Language::Korean => None,
        Language::English => EN_MAP.get(korean).copied(),
        Language::Japanese => JA_MAP.get(korean).copied(),
        Language::Chinese => ZH_MAP.get(korean).copied(),
    }
}

/// Translates `korean` according to the currently active language.
pub fn t(korean: &str) -> String {
    translate(current_language(), korean)
}

/// Translates `korean` for an explicit target `lang`.
pub fn translate(lang: Language, korean: &str) -> String {
    if lang == Language::Korean || korean.is_empty() {
        return korean.to_string();
    }
    if let Some(exact) = lookup_exact(lang, korean) {
        return exact.to_string();
    }
    if !has_hangul(korean) {
        return korean.to_string();
    }

    if lang == current_language() {
        let guard = CACHE.read();
        if guard.lang == lang
            && let Some(hit) = guard.joined.get(korean)
        {
            return hit.clone();
        }
    }

    let joined = join_pieces(lang, korean);
    if lang == current_language() {
        let mut guard = CACHE.write();
        if guard.lang == lang {
            if guard.joined.len() > MAX_CACHE_ENTRIES {
                guard.joined.clear();
            }
            guard.joined.insert(korean.to_string(), joined.clone());
        }
    }
    joined
}

fn join_pieces(lang: Language, korean: &str) -> String {
    let mut result = String::with_capacity(korean.len());
    let mut any = false;
    let mut at = 0usize;
    let bytes = korean.as_bytes();

    while at < korean.len() {
        let next_match = AC.find(&korean[at..]);
        let match_start = next_match.map(|m| at + m.start()).unwrap_or(korean.len());

        while at < match_start {
            // Match short counters only immediately after an ASCII digit, and not when followed by Hangul.
            if at > 0 && bytes[at - 1].is_ascii_digit() {
                let mut matched_counter = false;
                for unit in COUNTERS {
                    if let Some(rest) = korean[at..].strip_prefix(unit) {
                        let next_is_hangul = rest.chars().next().is_some_and(is_hangul_syllable);
                        if !next_is_hangul
                            && let Some(translated) = lookup_exact(lang, unit)
                        {
                            result.push_str(translated);
                            at += unit.len();
                            any = true;
                            matched_counter = true;
                            break;
                        }
                    }
                }
                if matched_counter {
                    if at > match_start {
                        break;
                    }
                    continue;
                }
            }

            let ch = korean[at..].chars().next().unwrap();
            result.push(ch);
            at += ch.len_utf8();
        }

        if at == match_start
            && let Some(m) = next_match
        {
            let key = PIECES[m.pattern().as_usize()];
            if let Some(translated) = lookup_exact(lang, key) {
                result.push_str(translated);
            } else {
                result.push_str(key);
            }
            at += key.len();
            any = true;
        }
    }

    if any { result } else { korean.to_string() }
}

/// Converts a Korean date format string (e.g. `"M월 d일 dddd"`) into the target language's format pattern.
pub fn date_format_pattern(lang: Language, korean_format: &str) -> String {
    match lang {
        Language::Korean => korean_format.to_string(),
        Language::English => {
            if korean_format == "M월 d일 dddd" {
                "dddd, MMMM d".to_string()
            } else if korean_format == "yyyy년 M월 d일 dddd" {
                "dddd, MMMM d, yyyy".to_string()
            } else if korean_format == "M월" {
                "MMMM".to_string()
            } else {
                korean_format
                    .replace("yyyy년 M월 d일", "MMMM d, yyyy")
                    .replace("yyyy년 M월", "MMMM yyyy")
                    .replace("M월 d일", "MMM d")
            }
        }
        Language::Japanese | Language::Chinese => korean_format
            .replace('년', "年")
            .replace('월', "月")
            .replace('일', "日"),
    }
}

/// Formats a `SYSTEMTIME` using Win32 `GetDateFormatEx` and the localized format pattern.
pub fn format_date(day: &SYSTEMTIME, korean_format: &str) -> String {
    format_date_for(current_language(), day, korean_format)
}

/// Formats a `SYSTEMTIME` for an explicit `Language`.
pub fn format_date_for(lang: Language, day: &SYSTEMTIME, korean_format: &str) -> String {
    let pattern = date_format_pattern(lang, korean_format);
    let locale_wide = to_wide_null(lang.bcp47());
    let format_wide = to_wide_null(&pattern);
    let mut buf = [0u16; 96];

    // SAFETY: `locale_wide` and `format_wide` are NUL-terminated UTF-16 slices, `day` points to a valid
    // `SYSTEMTIME`, and `buf` is a mutable 96-element `u16` buffer passed with its exact length.
    let len = unsafe {
        GetDateFormatEx(
            PCWSTR(locale_wide.as_ptr()),
            ENUM_DATE_FORMATS_FLAGS(0),
            Some(day),
            PCWSTR(format_wide.as_ptr()),
            Some(&mut buf),
            None,
        )
    };
    if len == 0 {
        return String::new();
    }
    from_wide_slice(&buf)
}

/// Returns a null `PCWSTR` (`LOCALE_NAME_USER_DEFAULT`) when Korean is active.
pub fn win32_locale_or_user_default() -> PCWSTR {
    PCWSTR::null()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_and_joined_translations_match_cpp_samples() {
        for lang in [
            Language::Korean,
            Language::English,
            Language::Japanese,
            Language::Chinese,
        ] {
            assert!(!translate(lang, "설정").is_empty());
            assert!(!translate(lang, "빠른 설정").is_empty());
            assert!(!translate(lang, "알림 지우기").is_empty());
            assert!(!translate(lang, "최근 열람").is_empty());
            assert!(!translate(lang, "Wi-Fi 끄기").is_empty());

            if lang != Language::Korean {
                let offset = match lang {
                    Language::English => "+9h",
                    Language::Japanese => "+9時間",
                    Language::Chinese => "+9小时",
                    Language::Korean => unreachable!(),
                };
                assert_eq!(translate(lang, "+9시간"), offset);
                assert!(!has_hangul(&translate(lang, "숨긴 앱 3개")));
                assert_eq!(translate(lang, "3개발"), "3개발");
            }
        }
    }

    #[test]
    fn date_formatting_works_across_all_languages() {
        let day = SYSTEMTIME {
            wYear: 2026,
            wMonth: 11,
            wDayOfWeek: 1,
            wDay: 30,
            wHour: 9,
            wMinute: 5,
            wSecond: 0,
            wMilliseconds: 0,
        };
        assert_eq!(
            format_date_for(Language::English, &day, "M월 d일 dddd"),
            "Monday, November 30"
        );
        assert_eq!(
            format_date_for(Language::English, &day, "yyyy년 M월"),
            "November 2026"
        );
        assert_eq!(
            format_date_for(Language::Japanese, &day, "yyyy년 M월"),
            "2026年 11月"
        );
        assert_eq!(
            format_date_for(Language::Chinese, &day, "M월 d일"),
            "11月 30日"
        );
    }

    #[test]
    fn language_switch_updates_cache_and_which() {
        set_language(Language::English);
        assert_eq!(which(), 1);
        assert!(!is_korean());
        assert_eq!(t("설정"), "Settings");

        set_language(Language::Korean);
        assert_eq!(which(), 0);
        assert!(is_korean());
        assert_eq!(t("설정"), "설정");
    }
}

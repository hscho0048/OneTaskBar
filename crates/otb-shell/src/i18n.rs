//! Win32 locale detection and `GetDateFormatEx` formatting backed by `otb-i18n` patterns.

use otb_core::Settings;
use otb_core::text::{from_wide_slice, to_wide_null};
use otb_i18n::{Language, current_language, date_format_pattern, reload_settings};
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::Globalization::{
    ENUM_DATE_FORMATS_FLAGS, GetDateFormatEx, GetUserDefaultUILanguage,
};
use windows::Win32::System::SystemServices::{LANG_CHINESE, LANG_JAPANESE, LANG_KOREAN};
use windows::core::PCWSTR;

/// Maps the current Windows user UI language to the closest supported `Language`.
pub fn system_ui_language() -> Language {
    // SAFETY: `GetUserDefaultUILanguage` takes no pointers and returns a Win32 `LANGID`.
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    let primary = (lang_id & 0x03FF) as u32;
    match primary {
        LANG_KOREAN => Language::Korean,
        LANG_JAPANESE => Language::Japanese,
        LANG_CHINESE => Language::Chinese,
        _ => Language::English,
    }
}

/// Reloads `otb-i18n`'s active language from `Settings`, falling back to the Windows UI language for `"auto"`.
pub fn reload_from_settings(settings: &Settings) {
    reload_settings(settings, system_ui_language());
}

/// Formats `day` with Win32 `GetDateFormatEx` using the active language in `otb-i18n`.
pub fn format_date(day: &SYSTEMTIME, korean_format: &str) -> String {
    format_date_for(current_language(), day, korean_format)
}

/// Formats `day` with Win32 `GetDateFormatEx` for an explicit `Language`.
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn system_ui_language_returns_supported_variant() {
        let lang = system_ui_language();
        assert!(!lang.bcp47().is_empty());
    }
}

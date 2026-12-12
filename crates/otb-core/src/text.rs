use std::ffi::OsStr;
use std::os::windows::ffi::{OsStrExt, OsStringExt};

/// Encodes a UTF-8 `&str` as a NUL-terminated UTF-16 `Vec<u16>` for Win32 APIs.
pub fn to_wide_null(text: &str) -> Vec<u16> {
    OsStr::new(text)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Decodes a UTF-16 slice (stopping at the first NUL if present) into a `String`.
pub fn from_wide_slice(wide: &[u16]) -> String {
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    std::ffi::OsString::from_wide(&wide[..end])
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_round_trip() {
        let sample = "One TaskBar · 빠른 설정";
        let w = to_wide_null(sample);
        assert_eq!(*w.last().unwrap(), 0);
        assert_eq!(from_wide_slice(&w), sample);
    }
}

//! Linear-time $O(N)$ URL classifier replacing `std::wregex` (`SearchData.cpp:232-255`, §7.1 #1).

/// Returns `true` when `raw` matches `[https?://]([a-z0-9-]+.)+[a-z]{2,}(:digits)?(/nonwhite*)?`
/// using a strict linear pass (`O(n)`, zero regex engine or backtracking).
pub fn looks_like_site(raw: &str) -> bool {
    let text = raw.trim_matches(|c| c == ' ' || c == '\t');
    if text.is_empty() || text.chars().any(char::is_whitespace) {
        return false;
    }
    let bytes = text.as_bytes();
    let mut i = 0;

    // Optional case-insensitive `http://` or `https://` using byte slice (UTF-8 safe).
    if bytes.get(..7).is_some_and(|p| p.eq_ignore_ascii_case(b"http://")) {
        i = 7;
    } else if bytes.get(..8).is_some_and(|p| p.eq_ignore_ascii_case(b"https://")) {
        i = 8;
    }

    // Parse host portion ending at ':', '/', or end.
    let host_end = bytes[i..]
        .iter()
        .position(|&b| b == b':' || b == b'/')
        .map_or(bytes.len(), |offset| i + offset);
    if !is_valid_host(&bytes[i..host_end]) {
        return false;
    }

    let mut pos = host_end;
    if pos < bytes.len() && bytes[pos] == b':' {
        pos += 1;
        let port_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == port_start {
            return false;
        }
    }

    if pos == bytes.len() {
        return true;
    }
    bytes[pos] == b'/' && !text[pos + 1..].chars().any(char::is_whitespace)
}

#[inline]
fn is_valid_host(host: &[u8]) -> bool {
    let mut labels = host.split(|&b| b == b'.');
    let mut count = 0usize;
    let mut last_label: &[u8] = b"";
    for label in &mut labels {
        if label.is_empty()
            || !label
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        {
            return false;
        }
        last_label = label;
        count += 1;
    }
    count >= 2 && last_label.len() >= 2 && last_label.iter().all(u8::is_ascii_alphabetic)
}

/// Normalizes a site address with `https://` when missing or builds a percent-encoded Google search URL.
pub fn web_address(raw: &str) -> String {
    let text = raw.trim_matches(|c| c == ' ' || c == '\t');
    let bytes = text.as_bytes();
    if looks_like_site(text) {
        if bytes.get(..7).is_some_and(|p| p.eq_ignore_ascii_case(b"http://"))
            || bytes.get(..8).is_some_and(|p| p.eq_ignore_ascii_case(b"https://"))
        {
            return text.to_owned();
        }
        return format!("https://{text}");
    }
    let mut out = String::from("https://www.google.com/search?q=");
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for b in text.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0xF) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_questions_are_encoded_and_only_web_sites_open_as_sites() {
        // Search: every reserved byte and every non-ASCII one percent-encoded, so the question changes no parameter.
        assert_eq!(web_address("C# & .NET"), "https://www.google.com/search?q=C%23%20%26%20.NET");
        assert_eq!(web_address("a&b=c?d+e"), "https://www.google.com/search?q=a%26b%3Dc%3Fd%2Be");
        assert_eq!(web_address("한글"), "https://www.google.com/search?q=%ED%95%9C%EA%B8%80");
        // Only http/https (or none, given https://) opens as a site; any other scheme goes to the web search.
        for other in ["file:///C:/Windows/notepad.exe", "ms-settings:privacy", "shell:startup", "javascript:alert(1)", "mailto:a@b.co", "ftp://example.com"] {
            assert!(!looks_like_site(other), "{other}");
            assert!(web_address(other).starts_with("https://www.google.com/search?q="), "{other}");
        }
        assert_eq!(web_address("example.com/x"), "https://example.com/x");
    }

    #[test]
    fn linear_url_classifier_handles_sites_edge_cases_and_searches() {
        assert!(looks_like_site("example.com"));
        assert!(looks_like_site("HTTPS://Sub.Domain-1.co.kr:8443/path?a=1&b=2"));
        assert!(!looks_like_site("localhost"));
        assert!(!looks_like_site("a.b"));
        assert!(!looks_like_site("example..com"));
        assert!(!looks_like_site("example.com/has space"));
        assert!(!looks_like_site("just a search query"));

        assert_eq!(web_address("github.com"), "https://github.com");
        assert_eq!(web_address("http://example.com"), "http://example.com");
        assert_eq!(
            web_address("안녕 world!"),
            "https://www.google.com/search?q=%EC%95%88%EB%85%95%20world%21"
        );
    }

    #[test]
    fn repro_korean_non_ascii_queries_over_7_bytes_do_not_panic() {
        for q in ["네이버", "카카오톡", "유튜브", "안녕하세요"] {
            assert!(!looks_like_site(q));
            let addr = web_address(q);
            assert!(addr.starts_with("https://www.google.com/search?q="));
        }
        assert!(looks_like_site("naver.com/네이버"));
    }
}

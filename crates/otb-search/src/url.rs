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

    // Optional case-insensitive `http://` or `https://`
    if text.len() >= 7 && text[..7].eq_ignore_ascii_case("http://") {
        i = 7;
    } else if text.len() >= 8 && text[..8].eq_ignore_ascii_case("https://") {
        i = 8;
    }

    // Parse host portion ending at ':', '/', or end
    let host_end = bytes[i..]
        .iter()
        .position(|&b| b == b':' || b == b'/')
        .map_or(bytes.len(), |offset| i + offset);
    let host = &text[i..host_end];
    if !is_valid_host(host) {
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
fn is_valid_host(host: &str) -> bool {
    let mut labels = host.split('.');
    let mut count = 0usize;
    let mut last_label = "";
    for label in &mut labels {
        if label.is_empty()
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
        last_label = label;
        count += 1;
    }
    count >= 2 && last_label.len() >= 2 && last_label.bytes().all(|b| b.is_ascii_alphabetic())
}

/// Normalizes a site address with `https://` when missing or builds a percent-encoded Google search URL.
pub fn web_address(raw: &str) -> String {
    let text = raw.trim_matches(|c| c == ' ' || c == '\t');
    if looks_like_site(text) {
        if (text.len() >= 7 && text[..7].eq_ignore_ascii_case("http://"))
            || (text.len() >= 8 && text[..8].eq_ignore_ascii_case("https://"))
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
}

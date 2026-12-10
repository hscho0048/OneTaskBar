//! Pure-Rust Hangul 2-beolsik layout conversion, NFKC-aligned folding, chosung initials, and pre-folded matching.
//!
//! Ported from `native/src/search/SearchText.h` and `native/src/search/SearchText.cpp:13-285` without Win32 APIs.

const CHO: [char; 19] = [
    'ㄱ', 'ㄲ', 'ㄴ', 'ㄷ', 'ㄸ', 'ㄹ', 'ㅁ', 'ㅂ', 'ㅃ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅉ', 'ㅊ',
    'ㅋ', 'ㅌ', 'ㅍ', 'ㅎ',
];
const JUNG: [char; 21] = [
    'ㅏ', 'ㅐ', 'ㅑ', 'ㅒ', 'ㅓ', 'ㅔ', 'ㅕ', 'ㅖ', 'ㅗ', 'ㅘ', 'ㅙ', 'ㅚ', 'ㅛ', 'ㅜ', 'ㅝ',
    'ㅞ', 'ㅟ', 'ㅠ', 'ㅡ', 'ㅢ', 'ㅣ',
];
const JONG: [char; 28] = [
    ' ', 'ㄱ', 'ㄲ', 'ㄳ', 'ㄴ', 'ㄵ', 'ㄶ', 'ㄷ', 'ㄹ', 'ㄺ', 'ㄻ', 'ㄼ', 'ㄽ', 'ㄾ', 'ㄿ',
    'ㅀ', 'ㅁ', 'ㅂ', 'ㅄ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅊ', 'ㅋ', 'ㅌ', 'ㅍ', 'ㅎ',
];

const LETTERS: [char; 26] = [
    'q', 'w', 'e', 'r', 't', 'y', 'u', 'i', 'o', 'p', 'a', 's', 'd', 'f', 'g', 'h', 'j', 'k', 'l',
    'z', 'x', 'c', 'v', 'b', 'n', 'm',
];
const PLAIN: [char; 26] = [
    'ㅂ', 'ㅈ', 'ㄷ', 'ㄱ', 'ㅅ', 'ㅛ', 'ㅕ', 'ㅑ', 'ㅐ', 'ㅔ', 'ㅁ', 'ㄴ', 'ㅇ', 'ㄹ', 'ㅎ',
    'ㅗ', 'ㅓ', 'ㅏ', 'ㅣ', 'ㅋ', 'ㅌ', 'ㅊ', 'ㅍ', 'ㅠ', 'ㅜ', 'ㅡ',
];
const SHIFT_LETTERS: [char; 7] = ['q', 'w', 'e', 'r', 't', 'o', 'p'];
const SHIFT_JAMO: [char; 7] = ['ㅃ', 'ㅉ', 'ㄸ', 'ㄲ', 'ㅆ', 'ㅒ', 'ㅖ'];

const VOWEL_PAIRS: [(char, char, char); 7] = [
    ('ㅗ', 'ㅏ', 'ㅘ'),
    ('ㅗ', 'ㅐ', 'ㅙ'),
    ('ㅗ', 'ㅣ', 'ㅚ'),
    ('ㅜ', 'ㅓ', 'ㅝ'),
    ('ㅜ', 'ㅔ', 'ㅞ'),
    ('ㅜ', 'ㅣ', 'ㅟ'),
    ('ㅡ', 'ㅣ', 'ㅢ'),
];

const END_PAIRS: [(char, char, char); 11] = [
    ('ㄱ', 'ㅅ', 'ㄳ'),
    ('ㄴ', 'ㅈ', 'ㄵ'),
    ('ㄴ', 'ㅎ', 'ㄶ'),
    ('ㄹ', 'ㄱ', 'ㄺ'),
    ('ㄹ', 'ㅁ', 'ㄻ'),
    ('ㄹ', 'ㅂ', 'ㄼ'),
    ('ㄹ', 'ㅅ', 'ㄽ'),
    ('ㄹ', 'ㅌ', 'ㄾ'),
    ('ㄹ', 'ㅍ', 'ㄿ'),
    ('ㄹ', 'ㅎ', 'ㅀ'),
    ('ㅂ', 'ㅅ', 'ㅄ'),
];

const APP_ALIASES: [(&str, &str); 76] = [
    ("chatgpt", "챗지피티 챗GPT 챗쥐피티 지피티"),
    ("codex", "코덱스"),
    ("claude", "클로드"),
    ("chrome", "크롬 구글크롬"),
    ("edge", "엣지 마이크로소프트엣지"),
    ("firefox", "파이어폭스 파폭"),
    ("whale", "웨일 네이버웨일"),
    ("opera", "오페라"),
    ("brave", "브레이브"),
    ("samsung internet", "삼성인터넷 삼성브라우저"),
    ("steam", "스팀"),
    ("epicgames", "에픽게임즈 에픽"),
    ("discord", "디스코드 디코"),
    ("spotify", "스포티파이 스포티"),
    ("telegram", "텔레그램 텔레"),
    ("slack", "슬랙"),
    ("zoom", "줌"),
    ("teams", "팀즈 팀스"),
    ("line", "라인"),
    ("kakaotalk", "카카오톡 카톡"),
    ("notion", "노션"),
    ("obsidian", "옵시디언"),
    ("figma", "피그마"),
    ("obs", "오비에스 방송"),
    ("vlc", "브이엘씨"),
    ("potplayer", "팟플레이어"),
    ("youtube", "유튜브"),
    ("netflix", "넷플릭스"),
    ("github", "깃허브 깃헙"),
    ("visual studio code", "비주얼스튜디오코드 브이에스코드 비쥬얼스튜디오"),
    ("visual studio", "비주얼스튜디오 비쥬얼스튜디오"),
    ("vscode", "브이에스코드 비주얼스튜디오코드"),
    ("powershell", "파워쉘 파워셸 파워쉘"),
    ("terminal", "터미널 명령 프롬프트"),
    ("word", "워드"),
    ("excel", "엑셀"),
    ("powerpoint", "파워포인트 피피티"),
    ("onenote", "원노트"),
    ("outlook", "아웃룩"),
    ("photoshop", "포토샵 포샵"),
    ("illustrator", "일러스트레이터 일러스트"),
    ("premiere", "프리미어"),
    ("lightroom", "라이트룸"),
    ("minecraft", "마인크래프트 마크"),
    ("league of legends", "리그오브레전드 롤"),
    ("riot", "라이엇"),
    ("battle.net", "배틀넷"),
    ("valorant", "발로란트 발로"),
    ("overwatch", "오버워치"),
    ("paint", "그림판"),
    ("notepad", "메모장"),
    ("calculator", "계산기"),
    ("explorer", "탐색기 파일"),
    ("settings", "설정"),
    ("store", "스토어 마이크로소프트스토어"),
    ("whatsapp", "왓츠앱 왓츠앱"),
    ("instagram", "인스타그램 인스타"),
    ("twitter", "트위터"),
    ("facebook", "페이스북"),
    ("tiktok", "틱톡"),
    ("twitch", "트위치"),
    ("dropbox", "드롭박스"),
    ("onedrive", "원드라이브"),
    ("google drive", "구글드라이브"),
    ("adobe", "어도비"),
    ("autocad", "오토캐드"),
    ("blender", "블렌더"),
    ("unity", "유니티"),
    ("docker", "도커"),
    ("python", "파이썬"),
    ("java", "자바"),
    ("zip", "압축 알집"),
    ("winrar", "윈라르 압축"),
    ("7-zip", "세븐집 압축"),
    ("bandizip", "반디집 압축"),
    ("everything", "에브리씽"),
];

#[inline]
fn pos_of(slice: &[char], target: char) -> Option<usize> {
    slice.iter().position(|&c| c == target)
}

fn key_to_jamo(letter: char) -> Option<char> {
    let lower = letter.to_ascii_lowercase();
    let idx = pos_of(&LETTERS, lower)?;
    if letter != lower
        && let Some(shifted) = pos_of(&SHIFT_LETTERS, lower)
    {
        return Some(SHIFT_JAMO[shifted]);
    }
    Some(PLAIN[idx])
}

#[inline]
fn pair(table: &[(char, char, char)], first: char, second: char) -> Option<char> {
    table
        .iter()
        .find(|&&(a, b, _)| a == first && b == second)
        .map(|&(_, _, out)| out)
}

#[inline]
fn split_pair(table: &[(char, char, char)], joined: char) -> Option<(char, char)> {
    table
        .iter()
        .find(|&&(_, _, c)| c == joined)
        .map(|&(a, b, _)| (a, b))
}

struct Composer {
    output: String,
    cho: Option<usize>,
    jung: Option<usize>,
    jong: usize,
}

impl Composer {
    fn new() -> Self {
        Self {
            output: String::new(),
            cho: None,
            jung: None,
            jong: 0,
        }
    }

    fn finish(mut self) -> String {
        self.flush();
        self.output
    }

    fn other(&mut self, value: char) {
        self.flush();
        self.output.push(value);
    }

    fn add(&mut self, jamo: char) {
        if let Some(vowel) = pos_of(&JUNG, jamo) {
            self.add_vowel(vowel);
            return;
        }
        let start = pos_of(&CHO, jamo);
        if self.cho.is_none() || self.jung.is_none() {
            self.flush();
            self.cho = start;
            return;
        }
        if self.jong == 0 {
            if let Some(end) = pos_of(&JONG, jamo)
                && end > 0
            {
                self.jong = end;
                return;
            }
            self.flush();
            self.cho = start;
            return;
        }
        if let Some(joined) = pair(&END_PAIRS, JONG[self.jong], jamo) {
            self.jong = pos_of(&JONG, joined).unwrap_or(0);
            return;
        }
        self.flush();
        self.cho = start;
    }

    fn flush(&mut self) {
        match (self.cho, self.jung) {
            (Some(c), Some(j)) => {
                let code = 0xAC00 + (c * 21 + j) * 28 + self.jong;
                if let Some(ch) = char::from_u32(code as u32) {
                    self.output.push(ch);
                }
            }
            (Some(c), None) => self.output.push(CHO[c]),
            (None, Some(j)) => self.output.push(JUNG[j]),
            (None, None) => {}
        }
        self.cho = None;
        self.jung = None;
        self.jong = 0;
    }

    fn add_vowel(&mut self, vowel: usize) {
        if self.cho.is_some() && self.jung.is_none() {
            self.jung = Some(vowel);
            return;
        }
        if self.cho.is_some()
            && let Some(j) = self.jung
            && self.jong == 0
            && let Some(joined) = pair(&VOWEL_PAIRS, JUNG[j], JUNG[vowel])
        {
            self.jung = pos_of(&JUNG, joined);
            return;
        }
        if self.cho.is_some() && self.jung.is_some() && self.jong > 0 {
            let last = JONG[self.jong];
            let carried = if let Some((first_end, next_cho)) = split_pair(&END_PAIRS, last) {
                self.jong = pos_of(&JONG, first_end).unwrap_or(0);
                pos_of(&CHO, next_cho)
            } else {
                self.jong = 0;
                pos_of(&CHO, last)
            };
            self.flush();
            self.cho = carried;
            self.jung = Some(vowel);
            return;
        }
        self.flush();
        self.jung = Some(vowel);
    }
}

fn spell_jamo(out: &mut String, jamo: char) {
    if let Some((a, b)) = split_pair(&VOWEL_PAIRS, jamo) {
        spell_jamo(out, a);
        spell_jamo(out, b);
        return;
    }
    if let Some((a, b)) = split_pair(&END_PAIRS, jamo) {
        spell_jamo(out, a);
        spell_jamo(out, b);
        return;
    }
    if let Some(shifted) = pos_of(&SHIFT_JAMO, jamo) {
        out.push(SHIFT_LETTERS[shifted].to_ascii_uppercase());
        return;
    }
    if let Some(idx) = pos_of(&PLAIN, jamo) {
        out.push(LETTERS[idx]);
    }
}

/// Converts text typed in the English layout into composed Hangul (`SearchText.cpp:199-207`).
///
/// Example: `"qmfkdnwj"` -> `"브라우저"`.
pub fn from_english_layout(text: &str) -> String {
    let mut composer = Composer::new();
    for ch in text.chars() {
        match key_to_jamo(ch) {
            Some(jamo) => composer.add(jamo),
            None => composer.other(ch),
        }
    }
    composer.finish()
}

/// Converts Hangul text typed mistakenly into the corresponding English keyboard keys (`SearchText.cpp:209-225`).
///
/// Example: `"챗"` -> `"cot"`, `"채"` -> `"co"`.
pub fn to_english_layout(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for ch in text.chars() {
        let cp = ch as u32;
        if (0xAC00..=0xD7A3).contains(&cp) {
            let idx = (cp - 0xAC00) as usize;
            spell_jamo(&mut result, CHO[idx / 588]);
            spell_jamo(&mut result, JUNG[(idx % 588) / 28]);
            let end = idx % 28;
            if end > 0 {
                spell_jamo(&mut result, JONG[end]);
            }
        } else if (0x3131..=0x3163).contains(&cp) {
            spell_jamo(&mut result, ch);
        } else {
            result.push(ch);
        }
    }
    result
}

/// Returns the trimmed query plus its swapped-layout reading when length >= 2 and single-script (`SearchText.cpp:227-242`).
pub fn variants(raw: &str) -> Vec<String> {
    let query = raw.trim_matches(|c| c == ' ' || c == '\t');
    let mut result = vec![query.to_owned()];
    if query.chars().count() < 2 {
        return result;
    }
    let has_latin = query.chars().any(|c| c.is_ascii_alphabetic());
    let has_hangul = query.chars().any(|c| {
        let cp = c as u32;
        (0xAC00..=0xD7A3).contains(&cp) || (0x3131..=0x3163).contains(&cp)
    });
    if has_latin && !has_hangul {
        let korean = from_english_layout(query);
        if korean != query {
            result.push(korean);
        }
    } else if has_hangul && !has_latin {
        let english = to_english_layout(query);
        if english != query {
            result.push(english);
        }
    }
    result
}

fn words(text: &str) -> String {
    let mut out = String::new();
    let mut in_word = false;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            in_word = true;
        } else if in_word {
            out.push(' ');
            in_word = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Returns Korean aliases matching English app names found in `name` or `identity` (`SearchText.cpp:244-250`).
pub fn aliases(name: &str, identity: &str) -> String {
    let mut combined = String::with_capacity(name.len() + identity.len() + 1);
    combined.push_str(name);
    combined.push(' ');
    combined.push_str(identity);
    let haystack = format!(" {} ", words(&combined));
    let mut extra = String::new();
    for &(key, ko) in &APP_ALIASES {
        let needle = format!(" {} ", words(key));
        if haystack.contains(&needle) {
            extra.push(' ');
            extra.push_str(ko);
        }
    }
    extra
}

/// NFKC-aligned compatibility normalization helper matching Windows `NormalizationKC` for Latin,
/// fullwidth forms, and Hangul compatibility Jamo (`SearchText.cpp:252-265`).
#[inline]
fn fold_char(ch: char, out: &mut String) {
    // Fullwidth ASCII variants U+FF01..=U+FF5E -> ASCII 0x21..=0x7E
    let cp = ch as u32;
    if (0xFF01..=0xFF5E).contains(&cp)
        && let Some(ascii) = char::from_u32(cp - 0xFEE0)
    {
        for lc in ascii.to_lowercase() {
            if !lc.is_whitespace() {
                out.push(lc);
            }
        }
        return;
    }
    // Hangul Compatibility Jamo Choseong -> Unicode Leading Jamo (NFKC decomposition <compat> 1100..1112)
    // Ensures typed compatibility Jamo ("ㅋㅋ") matches `Initials("카카오")` (`\u{110F}`).
    if let Some(cho_idx) = CHO.iter().position(|&c| c == ch)
        && let Some(lead) = char::from_u32(0x1100 + cho_idx as u32)
    {
        out.push(lead);
        return;
    }
    // Hangul Compatibility Jamo Jungseong (0x314F..=0x3163) -> Jungseong Jamo (0x1161..=0x1175)
    if (0x314F..=0x3163).contains(&cp)
        && let Some(vowel) = char::from_u32(0x1161 + (cp - 0x314F))
    {
        out.push(vowel);
        return;
    }
    // Common ASCII/typographic compat decompositions under NFKC
    let compat = match ch {
        '\u{00A0}' | '\u{2002}'..='\u{200B}' | '\u{3000}' | '\u{FEFF}' => "",
        '\u{00B2}' => "2",
        '\u{00B3}' => "3",
        '\u{00B9}' => "1",
        '\u{FB00}' => "ff",
        '\u{FB01}' => "fi",
        '\u{FB02}' => "fl",
        '\u{FB03}' => "ffi",
        '\u{FB04}' => "ffl",
        _ => {
            if !ch.is_whitespace() {
                for lc in ch.to_lowercase() {
                    out.push(lc);
                }
            }
            return;
        }
    };
    out.push_str(compat);
}

/// NFKC-aligned lowercase whitespace-free fold (`SearchText.cpp:252-265`).
pub fn fold(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for ch in text.chars() {
        fold_char(ch, &mut result);
    }
    result
}

/// Computes `fold(text)` with each Hangul syllable replaced by its leading Jamo initial consonant (`SearchText.cpp:267-271`).
pub fn initials(text: &str) -> String {
    let folded = fold(text);
    let mut result = String::with_capacity(folded.len());
    for ch in folded.chars() {
        let cp = ch as u32;
        if (0xAC00..=0xD7A3).contains(&cp) {
            let lead = 0x1100 + (cp - 0xAC00) / 588;
            if let Some(jamo) = char::from_u32(lead) {
                result.push(jamo);
            }
        } else {
            result.push(ch);
        }
    }
    result
}

/// Pre-folded haystack target for zero-allocation search over catalog entries (§9 Phase 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoldedTarget {
    pub folded: String,
    pub initials: String,
}

impl FoldedTarget {
    pub fn from_text(text: &str) -> Self {
        Self {
            folded: fold(text),
            initials: initials(text),
        }
    }
}

/// Pre-folded query variants so each app match does zero normalization or allocations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedQuery {
    pub raw: String,
    pub folded: String,
    pub variant_words: Vec<Vec<String>>,
}

impl PreparedQuery {
    pub fn new(query: &str) -> Self {
        let mut variant_words = Vec::new();
        for variant in variants(query) {
            let ws: Vec<String> = variant
                .split_whitespace()
                .map(fold)
                .filter(|w| !w.is_empty())
                .collect();
            if !ws.is_empty() {
                variant_words.push(ws);
            }
        }
        Self {
            raw: query.to_owned(),
            folded: fold(query),
            variant_words,
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.variant_words.is_empty()
    }

    pub fn matches_target(&self, target: &FoldedTarget) -> bool {
        self.variant_words.iter().any(|words| {
            words
                .iter()
                .all(|w| target.folded.contains(w.as_str()) || target.initials.contains(w.as_str()))
        })
    }
}

/// Matches `query` against `text` (`SearchText.cpp:273-285`).
pub fn matches(text: &str, query: &str) -> bool {
    let target = FoldedTarget::from_text(text);
    PreparedQuery::new(query).matches_target(&target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_beolsik_and_chosung_match_cpp_searchtext_examples() {
        // C++ SearchText.h:10-23 examples
        assert_eq!(from_english_layout("qmfkdnwj"), "브라우저");
        assert_eq!(to_english_layout("챗"), "cot");
        assert_eq!(from_english_layout("Qmfk"), "쁘라"); // shifted Q -> ㅃ, m -> ㅡ
        assert_eq!(from_english_layout("Qb"), "쀼"); // shifted Q -> ㅃ, b -> ㅠ

        // Variants: bidirectional only for >= 2 chars single script
        assert_eq!(variants("qmfkdnwj"), vec!["qmfkdnwj", "브라우저"]);
        assert_eq!(variants("챗지"), vec!["챗지", "cotwl"]);
        assert_eq!(variants("a"), vec!["a"]);
        assert_eq!(variants("ab가"), vec!["ab가"]);

        // Aliases
        let alias = aliases("ChatGPT Desktop", "OpenAI.ChatGPT");
        assert!(alias.contains("챗지피티"));
        assert!(!aliases("Keyword", "MyKeyword").contains("워드")); // word boundary enforced

        // Chosung & Fold matching
        assert!(matches("카카오톡", "ㅋㅋㅇㅌ"));
        assert!(matches("카카오톡", "ㅋㅋㅇ"));
        assert!(!matches("카카오톡", "ㅋㅋㅌ"));
        assert!(matches("Visual Studio Code (VSCode)", "vscode"));
        assert!(matches("Chrome 크롬", "zmfha")); // "크롬" typed in English keys (z-m-f-h-a)
        assert!(matches("Chrome ＡＢＣ", "abc")); // fullwidth folding
        assert!(matches("Visual Studio Code", "studio code")); // multi-word query
    }
}

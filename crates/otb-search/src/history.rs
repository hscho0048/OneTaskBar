//! Bounded LRU recent search queries matching `search-history.json` (`native/src/search/SearchData.cpp:131-170`).

pub const MAX_HISTORY_ITEMS: usize = 10;
pub const MAX_QUERY_CHARS: usize = 120;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SearchHistory {
    items: Vec<String>,
}

impl SearchHistory {
    pub fn new() -> Self {
        Self { items: Vec::new() }
    }

    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        let raw_items: Vec<String> = serde_json::from_str(json)?;
        let mut out = Self::new();
        for raw in raw_items {
            let trimmed = raw.trim_matches(|c| c == ' ' || c == '\t');
            if trimmed.is_empty() {
                continue;
            }
            if !out
                .items
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(trimmed))
            {
                out.items.push(trimmed.to_owned());
                if out.items.len() >= MAX_HISTORY_ITEMS {
                    break;
                }
            }
        }
        Ok(out)
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(&self.items)
    }

    #[inline]
    pub fn items(&self) -> &[String] {
        &self.items
    }

    pub fn add(&mut self, raw: &str) {
        let query = raw.trim_matches(|c| c == ' ' || c == '\t');
        if query.is_empty() || query.chars().count() > MAX_QUERY_CHARS {
            return;
        }
        self.items
            .retain(|existing| !existing.eq_ignore_ascii_case(query));
        self.items.insert(0, query.to_owned());
        self.items.truncate(MAX_HISTORY_ITEMS);
    }

    pub fn remove(&mut self, query: &str) {
        self.items
            .retain(|existing| !existing.eq_ignore_ascii_case(query));
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_dedups_caps_at_ten_and_roundtrips_json() {
        let mut h = SearchHistory::new();
        for i in 1..=12 {
            h.add(&format!("query-{i}"));
        }
        assert_eq!(h.items().len(), MAX_HISTORY_ITEMS);
        assert_eq!(h.items()[0], "query-12");

        // Re-adding promoted case-insensitively
        h.add("  QUERY-5 ");
        assert_eq!(h.items()[0], "QUERY-5");
        assert_eq!(h.items().len(), MAX_HISTORY_ITEMS);

        h.add(&"x".repeat(MAX_QUERY_CHARS + 1));
        assert_eq!(h.items()[0], "QUERY-5");

        let json = h.to_json().expect("serialize");
        let parsed = SearchHistory::from_json(&json).expect("deserialize");
        assert_eq!(parsed, h);
    }
}

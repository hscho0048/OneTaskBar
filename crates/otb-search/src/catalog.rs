//! Pre-folded app catalog matching and recommendation ordering (`native/src/search/SearchData.cpp:72-129`).

use std::collections::HashSet;

use serde::{Deserialize, Deserializer};

use crate::search_text::{FoldedTarget, PreparedQuery, aliases, fold};

pub const MAX_APP_MATCHES: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogApp {
    pub name: String,
    pub app_id: String,
    pub search: String,
    pub folded_name: String,
    pub target: FoldedTarget,
}

impl CatalogApp {
    pub fn new(name: impl Into<String>, app_id: impl Into<String>) -> Self {
        let name = name.into();
        let app_id = app_id.into();
        let mut identity = String::with_capacity(app_id.len() + 32);
        identity.push_str(&app_id);
        identity.push(' ');
        identity.push_str(file_stem(&app_id));
        let extra = aliases(&name, &identity);
        let search = format!("{name}{extra}");
        let folded_name = fold(&name);
        let target = FoldedTarget::from_text(&search);
        Self {
            name,
            app_id,
            search,
            folded_name,
            target,
        }
    }

    #[inline]
    pub fn source(&self) -> String {
        format!("shell:AppsFolder\\{}", self.app_id)
    }
}

fn de_ticks_i64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RawTicks {
        Int(i64),
        UInt(u64),
        Float(f64),
    }
    Ok(match Option::<RawTicks>::deserialize(deserializer)? {
        Some(RawTicks::Int(v)) => v,
        Some(RawTicks::UInt(v)) => i64::try_from(v).unwrap_or(i64::MAX),
        Some(RawTicks::Float(v)) if v.is_finite() => v as i64,
        _ => 0,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentAppUse {
    pub key: String,
    pub used_utc_ticks: i64,
}

#[derive(Debug, Default, Clone)]
pub struct Catalog {
    apps: Vec<CatalogApp>,
}

#[derive(Deserialize)]
struct RawCatalogRow {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "AppID", default)]
    app_id: String,
}

#[derive(Deserialize)]
struct RawRecentRow {
    #[serde(rename = "Key", default)]
    key: String,
    #[serde(rename = "UsedUtcTicks", default, deserialize_with = "de_ticks_i64")]
    used_utc_ticks: i64,
}

impl Catalog {
    /// Builds a pre-folded deduplicated `Catalog` from `(name, app_id)` pairs.
    pub fn from_pairs<I, S1, S2>(entries: I) -> Self
    where
        I: IntoIterator<Item = (S1, S2)>,
        S1: Into<String>,
        S2: Into<String>,
    {
        let mut apps = Vec::new();
        let mut seen = HashSet::new();
        for (raw_name, raw_id) in entries {
            let name = raw_name.into();
            let app_id = raw_id.into();
            if name.is_empty() || app_id.is_empty() {
                continue;
            }
            if !seen.insert(app_id.to_lowercase()) {
                continue;
            }
            apps.push(CatalogApp::new(name, app_id));
        }
        Self { apps }
    }

    /// Parses legacy `apps.json` (`[{"Name":..., "AppID":...}]`), deduplicating by lowercase `AppID`.
    pub fn from_apps_json(json: &str) -> Result<Self, serde_json::Error> {
        let rows: Vec<RawCatalogRow> = serde_json::from_str(json)?;
        Ok(Self::from_pairs(rows.into_iter().map(|r| (r.name, r.app_id))))
    }

    #[inline]
    pub fn apps(&self) -> &[CatalogApp] {
        &self.apps
    }

    /// Returns up to `MAX_APP_MATCHES` (40) matching apps ranked: exact -> prefix -> substring/alias/chosung (`SearchData.cpp:89-105`).
    pub fn match_apps(&self, query: &str) -> Vec<&CatalogApp> {
        let prepared = PreparedQuery::new(query);
        if prepared.is_empty() {
            return Vec::new();
        }
        let mut found: Vec<&CatalogApp> = self
            .apps
            .iter()
            .filter(|app| prepared.matches_target(&app.target))
            .collect();

        let rank = |app: &CatalogApp| -> u8 {
            if app.folded_name == prepared.folded {
                0
            } else if app.folded_name.starts_with(&prepared.folded) {
                1
            } else {
                2
            }
        };

        found.sort_by(|a, b| {
            let ra = rank(a);
            let rb = rank(b);
            if ra != rb {
                return ra.cmp(&rb);
            }
            a.name.to_lowercase().cmp(&b.name.to_lowercase())
        });
        found.truncate(MAX_APP_MATCHES);
        found
    }

    /// Returns up to `count` recommended apps sorted descending by `used_utc_ticks` (`SearchData.cpp:107-129`).
    pub fn recommend(&self, recent: &[RecentAppUse], count: usize) -> Vec<&CatalogApp> {
        let mut uses: Vec<&RecentAppUse> =
            recent.iter().filter(|u| !u.key.is_empty()).collect();
        uses.sort_by(|a, b| b.used_utc_ticks.cmp(&a.used_utc_ticks));

        let mut result: Vec<&CatalogApp> = Vec::new();
        let mut seen_ids = HashSet::new();
        for use_entry in uses {
            let key_lower = use_entry.key.to_lowercase();
            if let Some(app) = self
                .apps
                .iter()
                .find(|a| a.app_id.to_lowercase() == key_lower)
                && seen_ids.insert(app.app_id.to_lowercase())
            {
                result.push(app);
                if result.len() >= count {
                    break;
                }
            }
        }
        result
    }

    pub fn parse_recent_json(json: &str) -> Result<Vec<RecentAppUse>, serde_json::Error> {
        let rows: Vec<RawRecentRow> = serde_json::from_str(json)?;
        Ok(rows
            .into_iter()
            .map(|r| RecentAppUse {
                key: r.key,
                used_utc_ticks: r.used_utc_ticks,
            })
            .collect())
    }
}

fn file_stem(path: &str) -> &str {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    match name.rfind('.') {
        Some(dot) => &name[..dot],
        None => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_deduplicates_ranks_exact_prefix_and_recommends() {
        let json = r#"[
            {"Name": "Google Chrome", "AppID": "Chrome"},
            {"Name": "Chrome Beta", "AppID": "chrome"},
            {"Name": "NotePad", "AppID": "Microsoft.WindowsNotepad_8wekyb3d8bbwe!App"},
            {"Name": "Notes", "AppID": "NotesApp"},
            {"Name": "ChatGPT", "AppID": "OpenAI.ChatGPT"}
        ]"#;
        let catalog = Catalog::from_apps_json(json).expect("valid apps json");
        assert_eq!(catalog.apps().len(), 4);

        let hits = catalog.match_apps("note");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].name, "NotePad");

        let exact = catalog.match_apps("notes");
        assert_eq!(exact[0].name, "Notes");

        // Alias + chosung search pre-folded at load time
        assert_eq!(catalog.match_apps("ㅈㅍㅌ")[0].name, "ChatGPT");

        let recent = vec![
            RecentAppUse {
                key: "chrome".into(),
                used_utc_ticks: 638_000_000_000_000_100,
            },
            RecentAppUse {
                key: "OpenAI.ChatGPT".into(),
                used_utc_ticks: 638_000_000_000_000_300,
            },
        ];
        let recs = catalog.recommend(&recent, 2);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].name, "ChatGPT");
        assert_eq!(recs[1].name, "Google Chrome");

        let parsed_recent = Catalog::parse_recent_json(
            r#"[{"Key":"chrome","UsedUtcTicks":638000000000000123}]"#,
        )
        .expect("64-bit ticks parse");
        assert_eq!(parsed_recent[0].used_utc_ticks, 638_000_000_000_000_123);
    }
}

//! Samsung Galaxy Buds model matching & Bluetooth HCI debounce controller
//! (`native/src/system/BudsModel.cpp`, `BudsWatcher.cpp`).

use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::dnd::DndState;

/// Default settle delay after HCI ACL connection before reading device name & battery (`BudsWatcher.cpp:100`).
pub const BUDS_SETTLE_DELAY: Duration = Duration::from_millis(400);

/// Matches Samsung Galaxy Buds model names in English and Korean (`BudsModel.cpp:7-10`).
pub fn is_buds_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    if lower.contains("버즈") {
        return true;
    }
    if let Some(idx) = lower.find("galaxy") {
        let tail = lower[idx + "galaxy".len()..].trim_start();
        if tail.starts_with("buds") {
            return true;
        }
    }
    let mut search = lower.as_str();
    while let Some(idx) = search.find("buds") {
        let after = search[idx + 4..].trim_start();
        let next_ok = after.starts_with(|c: char| c.is_ascii_digit())
            || ["pro", "live", "fe", "plus", "core", "on", "able"]
                .iter()
                .any(|kw| after.starts_with(kw));
        if next_ok {
            return true;
        }
        search = &search[idx + 4..];
    }
    false
}

/// Normalizes a device name to a canonical model key (`BudsModel.cpp:12-36`).
pub fn buds_model_name(name: &str) -> Option<&'static str> {
    let mut value: String = name
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_uppercase)
        .collect();

    let korean_replacements = [
        ("갤럭시", "GALAXY"),
        ("버즈", "BUDS"),
        ("프로", "PRO"),
        ("코어", "CORE"),
        ("라이브", "LIVE"),
        ("플러스", "PLUS"),
        ("BUDS온", "BUDSON"),
        ("BUDS에이블", "BUDSON"),
        ("BUDSABLE", "BUDSON"),
    ];
    for (from, to) in korean_replacements {
        if value.contains(from) {
            value = value.replace(from, to);
        }
    }

    let models = [
        ("BUDS4PRO", "Buds4Pro"),
        ("BUDS4", "Buds4"),
        ("BUDS3FE", "Buds3FE"),
        ("BUDS3PRO", "Buds3Pro"),
        ("BUDS3", "Buds3"),
        ("BUDS2PRO", "Buds2Pro"),
        ("BUDS2", "Buds2"),
        ("BUDSCORE", "BudsCore"),
        ("BUDSFE", "BudsFE"),
        ("BUDSLIVE", "BudsLive"),
        ("BUDSPRO", "BudsPro"),
        ("BUDSON", "BudsOn"),
        ("GALAXYBUDS", "Buds"),
    ];

    for (key, model) in models {
        if value.contains(key) {
            if key == "BUDSON" {
                let lower = name.to_lowercase();
                let valid = ["buds on", "budson", "buds able", "budsable", "버즈 온", "버즈온", "버즈 에이블", "버즈에이블"]
                    .iter()
                    .any(|pat| {
                        lower.find(pat).is_some_and(|at| {
                            let rest = &lower[at + pat.len()..];
                            rest.is_empty()
                                || rest.starts_with(|c: char| {
                                    c.is_whitespace() || matches!(c, '(' | '_' | '-')
                                })
                        })
                    });
                if !valid {
                    continue;
                }
            }
            return Some(model);
        }
    }
    None
}

/// Validates `DEV_BROADCAST_HANDLE::dbch_size` before reading trailing `HciEventInfo` payload
/// (`BudsWatcher.cpp:128-133` safety fix: ensures `dbch_size` covers fixed header + `HciEventInfo`).
pub fn validate_dev_broadcast_handle_len(dbch_size: u32, min_required_bytes: usize) -> bool {
    usize::try_from(dbch_size).is_ok_and(|sz| sz >= min_required_bytes)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudsConnectionNotice {
    pub address: u64,
    pub device_name: String,
    pub model: Option<&'static str>,
    pub detail: String,
}

/// Pure-state debounce coordinator replacing Win32 `SetTimer(400ms)` (`BudsWatcher.cpp:91-118`).
#[derive(Debug)]
pub struct BudsConnectionDebouncer {
    connected: HashSet<u64>,
    pending: Option<(u64, Instant)>,
    settle_delay: Duration,
}

impl Default for BudsConnectionDebouncer {
    fn default() -> Self {
        Self {
            connected: HashSet::new(),
            pending: None,
            settle_delay: BUDS_SETTLE_DELAY,
        }
    }
}

impl BudsConnectionDebouncer {
    pub fn on_hci_event(&mut self, address: u64, connects: bool, now: Instant) {
        if !connects {
            self.connected.remove(&address);
            if self.pending.is_some_and(|(a, _)| a == address) {
                self.pending = None;
            }
            return;
        }
        if self.connected.insert(address) {
            self.pending = Some((address, now + self.settle_delay));
        }
    }

    pub fn take_ready(
        &mut self,
        now: Instant,
        device_name: &str,
        battery_pct: Option<u8>,
        dnd: &DndState,
        accepts_notifications: bool,
    ) -> Option<BudsConnectionNotice> {
        let (addr, due) = self.pending?;
        if now < due {
            return None;
        }
        self.pending = None;
        if !is_buds_name(device_name) || !dnd.available || dnd.enabled || !accepts_notifications {
            return None;
        }
        let detail = match battery_pct {
            Some(pct) => format!("연결됨 · 배터리 {pct}%"),
            None => "연결됨".to_owned(),
        };
        Some(BudsConnectionNotice {
            address: addr,
            device_name: device_name.to_owned(),
            model: buds_model_name(device_name),
            detail,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_english_and_korean_buds_models_and_debounces_400ms() {
        assert!(is_buds_name("갤럭시 버즈3 프로 (A1B2)"));
        assert_eq!(buds_model_name("Galaxy Buds3 Pro"), Some("Buds3Pro"));
        assert_eq!(buds_model_name("갤럭시 버즈2 프로"), Some("Buds2Pro"));
        assert!(!is_buds_name("Sony WH-1000XM5"));

        assert!(!validate_dev_broadcast_handle_len(12, 48));
        assert!(validate_dev_broadcast_handle_len(48, 48));

        let t0 = Instant::now();
        let mut debouncer = BudsConnectionDebouncer::default();
        debouncer.on_hci_event(0x1122_3344_5566, true, t0);

        let dnd_ok = DndState {
            available: true,
            enabled: false,
            automatic: false,
            active_profile: "Off".into(),
        };
        assert!(
            debouncer
                .take_ready(t0 + Duration::from_millis(200), "Galaxy Buds3 Pro", Some(85), &dnd_ok, true)
                .is_none()
        );
        let notice = debouncer
            .take_ready(t0 + Duration::from_millis(450), "Galaxy Buds3 Pro", Some(85), &dnd_ok, true)
            .expect("settled notice");
        assert_eq!(notice.model, Some("Buds3Pro"));
        assert!(notice.detail.contains("85%"));
    }
}

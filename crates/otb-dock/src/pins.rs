//! The dock's pins and saved order (`native/src/shell/Pins.cpp` `LoadDockPins`, `Ranks`): `startup-dock-cache.json`
//! "Pins" (what the C# app resolved), else `dock-pins.json`; the order is `layout.json` "dock.apps". Read only: these
//! files change only when the user reorders or (un)pins by dragging (`Dock::take_reorders`).
//!
//! Limits: without the cache and with no `dock-pins.json` (a first run) the dock starts with no pins; the C++
//! fallback to the Windows taskbar's own pinned shortcuts (`TaskbarPins`) is not ported yet.

use otb_storage::{DataStore, LayoutData, PinRow, StartupDockCache};

use crate::state::Pin;

/// Where the pins came from (for the log).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinSource {
    StartupCache,
    DockPins,
    /// No cache and no `dock-pins.json`: the taskbar fallback is not ported, so none.
    Nothing,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DockPins {
    pub pins: Vec<Pin>,
    /// Saved dock order, as stored (`layout.json` "dock.apps").
    pub order: Vec<String>,
    pub source: PinSource,
}

/// Visible pins from stored rows (`ReadPins`): hidden ones and rows without a key are left out.
pub fn pins_from_rows(rows: &[PinRow]) -> Vec<Pin> {
    rows.iter()
        .filter(|r| !r.hidden && !r.key.is_empty())
        .map(|r| Pin {
            key: r.key.clone(),
            name: r.name.clone().unwrap_or_default(),
            app_id: r.app_id.clone().unwrap_or_default(),
            target: r.target.clone().unwrap_or_default(),
            executable: r.executable.clone().unwrap_or_default(),
            hidden: false,
        })
        .collect()
}

/// Loads the pins and order (`LoadDockPins`); unreadable files count as missing (and are left as they are).
pub fn load_dock_pins(store: &DataStore) -> DockPins {
    let order = store.load_typed::<LayoutData>("layout.json").ok().flatten().map(|l| l.dock_apps).unwrap_or_default();
    let cache = store.load_typed::<StartupDockCache>("startup-dock-cache.json").ok().flatten();
    let (mut pins, source) = match &cache {
        Some(cache) if !cache.pins.is_empty() => (pins_from_rows(&cache.pins), PinSource::StartupCache),
        _ => match store.load_typed::<Vec<PinRow>>("dock-pins.json").ok().flatten() {
            Some(rows) if !rows.is_empty() => (pins_from_rows(&rows), PinSource::DockPins),
            // ponytail: no `TaskbarPins` fallback (Windows taskbar shortcuts) yet; a first run shows an empty dock.
            _ => (Vec::new(), PinSource::Nothing),
        },
    };
    let rank = |key: &str| order.iter().position(|k| k.eq_ignore_ascii_case(key)).unwrap_or(usize::MAX);
    pins.sort_by_key(|p| rank(&p.key));
    tracing::info!(count = pins.len(), source = ?source, "dock pins");
    DockPins { pins, order, source }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with(files: &[(&str, &str)]) -> (tempfile::TempDir, DataStore) {
        let dir = tempfile::tempdir().expect("temp");
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).expect("write");
        }
        let store = DataStore::with_dirs(dir.path(), dir.path().join("native"));
        (dir, store)
    }

    #[test]
    fn cache_first_then_dock_pins_in_saved_order_and_files_untouched() {
        let layout = r#"{"dock.apps":["Code","edge"]}"#;
        let cache = r#"{"Pins":[{"Key":"edge","Name":"Edge"},{"Key":"gone","Hidden":true},{"Key":"code","Executable":"C:\\c.exe"},{"Key":""}]}"#;
        let (_dir, store) = store_with(&[("layout.json", layout), ("startup-dock-cache.json", cache)]);
        let loaded = load_dock_pins(&store);
        assert_eq!(loaded.source, PinSource::StartupCache);
        let keys: Vec<&str> = loaded.pins.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, ["code", "edge"], "hidden and keyless rows out; layout order, case-insensitive");
        assert_eq!(loaded.pins[0].executable, r"C:\c.exe");
        assert_eq!(std::fs::read_to_string(store.path_for("layout.json")).expect("read"), layout, "read only");

        let (_dir, store) = store_with(&[("startup-dock-cache.json", r#"{"Pins":[]}"#), ("dock-pins.json", r#"[{"Key":"x"}]"#)]);
        let loaded = load_dock_pins(&store);
        assert_eq!((loaded.source, loaded.pins.len()), (PinSource::DockPins, 1));

        let (_dir, store) = store_with(&[]);
        assert_eq!(load_dock_pins(&store).source, PinSource::Nothing, "first run: no pins");
    }
}

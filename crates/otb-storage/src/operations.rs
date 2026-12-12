use std::collections::{BTreeMap, HashSet};

use otb_core::{OtbError, Result};
use serde_json::Value;

use crate::schemas::{CatalogApp, LayoutData, PinRow, StartNode, StartupDockCache};
use crate::store::DataStore;

const MAX_START_LEAVES: usize = 120;

fn same_key(a: &str, b: &str) -> bool {
    !a.is_empty() && a.eq_ignore_ascii_case(b)
}

fn pin_from_row(app: &PinRow, hidden: bool) -> PinRow {
    PinRow {
        key: app.key.clone(),
        name: app.name.clone(),
        app_id: app.app_id.clone(),
        target: app.target.clone(),
        executable: app.executable.clone(),
        hidden,
        extra: app.extra.clone(),
    }
}

fn node_from_pin(app: &PinRow) -> StartNode {
    StartNode {
        key: app.key.clone(),
        name: app.name.clone(),
        app_id: app.app_id.clone(),
        target: app.target.clone(),
        executable: app.executable.clone(),
        children: None,
        extra: app.extra.clone(),
    }
}

/// Sanitizes a folder display name matching `data::FolderName`.
pub fn sanitize_folder_name(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .filter(|c| !c.is_control())
        .take(48)
        .collect();
    let trimmed = cleaned.trim_matches([' ', '\t']);
    if trimmed.is_empty() {
        "폴더".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Computes `Uri.EscapeDataString(name.ToUpperInvariant())` with `prefix`, matching `DataStore::FolderKey`.
pub fn folder_key(prefix: &str, name: &str) -> String {
    let upper = name.to_uppercase();
    let mut out = String::from(prefix);
    for b in upper.as_bytes() {
        let is_unreserved =
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
        if is_unreserved {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl DataStore {
    pub fn set_preference_bool(&self, key: &str, value: bool) -> Result<()> {
        if key.is_empty() {
            return Err(OtbError::InvalidInput("empty preference key".into()));
        }
        self.edit_settings_map(|map| {
            map.insert(key.to_string(), Value::Bool(value));
        })
    }

    pub fn set_preference_i32(&self, key: &str, value: i32) -> Result<()> {
        if key.is_empty() {
            return Err(OtbError::InvalidInput("empty preference key".into()));
        }
        self.edit_settings_map(|map| {
            map.insert(key.to_string(), Value::from(value));
        })
    }

    pub fn hidden_apps(&self) -> Result<Vec<String>> {
        let settings = self.load_settings()?;
        Ok(settings
            .hidden_apps
            .unwrap_or_default()
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect())
    }

    pub fn set_hidden_app(&self, key: &str, hidden: bool) -> Result<()> {
        if key.is_empty() {
            return Err(OtbError::InvalidInput("empty app key".into()));
        }
        self.edit_settings_map(|map| {
            let mut list: Vec<Value> = map
                .get("HiddenApps")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|v| v.as_str().is_some_and(|s| !same_key(s, key)))
                .collect();
            if hidden {
                list.push(Value::String(key.to_string()));
            }
            map.insert("HiddenApps".to_string(), Value::Array(list));
        })
    }

    /// Updates `dock-pins.json` and `startup-dock-cache.json` (`data::SetDockPinned`).
    pub fn set_dock_pinned(&self, app: &PinRow, pinned: bool) -> Result<()> {
        if app.key.is_empty() {
            return Err(OtbError::InvalidInput("empty app key".into()));
        }
        self.edit_json_value(
            "dock-pins.json",
            || Value::Array(Vec::new()),
            |val| {
                let mut rows: Vec<PinRow> = serde_json::from_value(val.clone())?;
                rows.retain(|r| !same_key(&r.key, &app.key));
                rows.push(pin_from_row(app, !pinned));
                *val = serde_json::to_value(rows)?;
                Ok(true)
            },
        )?;

        let _ = self.edit_json_value(
            "startup-dock-cache.json",
            || Value::Null,
            |val| {
                if !val.is_object() {
                    return Ok(false);
                }
                let mut cache: StartupDockCache = serde_json::from_value(val.clone())?;
                cache.pins.retain(|p| !same_key(&p.key, &app.key));
                if pinned {
                    cache.pins.push(pin_from_row(app, false));
                }
                *val = serde_json::to_value(cache)?;
                Ok(true)
            },
        )?;

        Ok(())
    }

    /// Updates `layout.json` `"dock.apps"` (`data::SetDockOrder`).
    pub fn set_dock_order(&self, before: &[String], after: &[String]) -> Result<bool> {
        if before.len() != after.len() {
            return Ok(false);
        }
        let unchanged = before
            .iter()
            .zip(after.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b));
        if unchanged {
            return Ok(false);
        }
        self.edit_json_value(
            "layout.json",
            || Value::Object(serde_json::Map::new()),
            |val| {
                if val.is_null() {
                    *val = Value::Object(serde_json::Map::new());
                }
                let mut layout: LayoutData = serde_json::from_value(val.clone())?;
                let mut all: Vec<String> = Vec::new();
                for item in &layout.dock_apps {
                    if !item.is_empty() && !all.iter().any(|x| x.eq_ignore_ascii_case(item)) {
                        all.push(item.clone());
                    }
                }
                for key in before {
                    if !all.iter().any(|x| x.eq_ignore_ascii_case(key)) {
                        all.push(key.clone());
                    }
                }
                let mut idx = 0usize;
                layout.dock_apps = all
                    .into_iter()
                    .map(|key| {
                        if before.iter().any(|b| b.eq_ignore_ascii_case(&key)) && idx < after.len() {
                            let rep = after[idx].clone();
                            idx += 1;
                            rep
                        } else {
                            key
                        }
                    })
                    .collect();
                *val = serde_json::to_value(layout)?;
                Ok(true)
            },
        )
    }

    pub fn is_start_pinned(&self, key: &str) -> Result<bool> {
        let Some(nodes) = self.load_typed::<Vec<StartNode>>("start-pins.json")? else {
            return Ok(false);
        };
        Ok(nodes.iter().any(|n| {
            same_key(&n.key, key)
                || n.children
                    .as_ref()
                    .is_some_and(|cs| cs.iter().any(|c| same_key(&c.key, key)))
        }))
    }

    pub fn set_start_pinned(&self, app: &PinRow, pinned: bool) -> Result<bool> {
        if app.key.is_empty() {
            return Err(OtbError::InvalidInput("empty app key".into()));
        }
        self.edit_json_value(
            "start-pins.json",
            || Value::Array(Vec::new()),
            |val| {
                let nodes: Vec<StartNode> = serde_json::from_value(val.clone())?;
                let already_pinned = nodes.iter().any(|n| {
                    same_key(&n.key, &app.key)
                        || n.children
                            .as_ref()
                            .is_some_and(|cs| cs.iter().any(|c| same_key(&c.key, &app.key)))
                });
                if pinned && already_pinned {
                    return Ok(false);
                }
                if !pinned && !already_pinned {
                    return Ok(false);
                }
                let mut next = Vec::with_capacity(nodes.len());
                let mut leaves = 0usize;
                for mut node in nodes {
                    if node.is_folder() {
                        let children: Vec<StartNode> = node
                            .children
                            .take()
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|c| !same_key(&c.key, &app.key))
                            .collect();
                        if children.is_empty() {
                            continue;
                        }
                        leaves += children.len();
                        node.children = Some(children);
                        next.push(node);
                    } else if !same_key(&node.key, &app.key) {
                        leaves += 1;
                        next.push(node);
                    }
                }
                if pinned {
                    if leaves >= MAX_START_LEAVES {
                        return Ok(false);
                    }
                    next.push(node_from_pin(app));
                }
                *val = serde_json::to_value(next)?;
                Ok(true)
            },
        )
    }

    pub fn save_catalog(&self, apps: &[CatalogApp]) -> Result<bool> {
        if apps.is_empty() {
            return Ok(false);
        }
        self.edit_json_value(
            "apps.json",
            || Value::Array(Vec::new()),
            |val| {
                let current: Vec<CatalogApp> = serde_json::from_value(val.clone())?;
                let before: HashSet<String> = current
                    .iter()
                    .map(|a| format!("{}\n{}", a.app_id, a.name))
                    .collect();
                let after: HashSet<String> = apps
                    .iter()
                    .map(|a| format!("{}\n{}", a.app_id, a.name))
                    .collect();
                if before == after {
                    return Ok(false);
                }
                *val = serde_json::to_value(apps)?;
                Ok(true)
            },
        )
    }

    pub fn create_folder(&self, file: &str, app_key: &str, folder_id: &str) -> Result<bool> {
        self.edit_json_value(
            file,
            || Value::Array(Vec::new()),
            |val| {
                let mut nodes: Vec<StartNode> = serde_json::from_value(val.clone())?;
                let mut changed = false;
                for node in &mut nodes {
                    if !node.is_folder() && same_key(&node.key, app_key) {
                        let child = node.clone();
                        *node = StartNode {
                            key: folder_id.to_string(),
                            name: Some("폴더".to_string()),
                            children: Some(vec![child]),
                            ..Default::default()
                        };
                        changed = true;
                        break;
                    }
                }
                if !changed {
                    return Ok(false);
                }
                *val = serde_json::to_value(nodes)?;
                Ok(true)
            },
        )
    }

    pub fn rename_folder(&self, file: &str, folder_id: &str, name: &str) -> Result<bool> {
        if name.trim().is_empty() {
            return Ok(false);
        }
        let target_name = sanitize_folder_name(name);
        self.edit_json_value(
            file,
            || Value::Array(Vec::new()),
            |val| {
                let mut nodes: Vec<StartNode> = serde_json::from_value(val.clone())?;
                let mut changed = false;
                for node in &mut nodes {
                    if node.is_folder() && same_key(&node.key, folder_id) {
                        if node.name.as_deref() == Some(target_name.as_str()) {
                            return Ok(false);
                        }
                        node.name = Some(target_name.clone());
                        changed = true;
                        break;
                    }
                }
                if !changed {
                    return Ok(false);
                }
                *val = serde_json::to_value(nodes)?;
                Ok(true)
            },
        )
    }

    pub fn extract_from_folder(&self, file: &str, key: &str) -> Result<bool> {
        self.edit_json_value(
            file,
            || Value::Array(Vec::new()),
            |val| {
                let mut nodes: Vec<StartNode> = serde_json::from_value(val.clone())?;
                for i in 0..nodes.len() {
                    if !nodes[i].is_folder() {
                        continue;
                    }
                    let Some(children) = nodes[i].children.as_mut() else {
                        continue;
                    };
                    if let Some(pos) = children.iter().position(|c| same_key(&c.key, key)) {
                        let extracted = children.remove(pos);
                        let empty = children.is_empty();
                        nodes.insert(i + 1, extracted);
                        if empty {
                            nodes.remove(i);
                        }
                        *val = serde_json::to_value(nodes)?;
                        return Ok(true);
                    }
                }
                Ok(false)
            },
        )
    }

    pub fn dissolve_folder(&self, file: &str, folder_id: &str) -> Result<bool> {
        self.edit_json_value(
            file,
            || Value::Array(Vec::new()),
            |val| {
                let mut nodes: Vec<StartNode> = serde_json::from_value(val.clone())?;
                let Some(pos) = nodes
                    .iter()
                    .position(|n| n.is_folder() && same_key(&n.key, folder_id))
                else {
                    return Ok(false);
                };
                let children = nodes[pos].children.take().unwrap_or_default();
                nodes.splice(pos..=pos, children);
                *val = serde_json::to_value(nodes)?;
                Ok(true)
            },
        )
    }

    pub fn combine_in_folder(
        &self,
        file: &str,
        source: &str,
        target: &str,
        new_folder_id: &str,
    ) -> Result<bool> {
        self.edit_json_value(
            file,
            || Value::Array(Vec::new()),
            |val| {
                let mut nodes: Vec<StartNode> = serde_json::from_value(val.clone())?;
                let Some(moving) = nodes.iter().position(|n| same_key(&n.key, source)) else {
                    return Ok(false);
                };
                let Some(mut anchor) = nodes.iter().position(|n| same_key(&n.key, target)) else {
                    return Ok(false);
                };
                if moving == anchor || nodes[moving].is_folder() {
                    return Ok(false);
                }
                let app = nodes.remove(moving);
                if anchor > moving {
                    anchor -= 1;
                }
                let into = &mut nodes[anchor];
                if into.is_folder() {
                    into.children.get_or_insert_with(Vec::new).push(app);
                } else {
                    let existing = into.clone();
                    *into = StartNode {
                        key: new_folder_id.to_string(),
                        name: Some("폴더".to_string()),
                        children: Some(vec![existing, app]),
                        ..Default::default()
                    };
                }
                *val = serde_json::to_value(nodes)?;
                Ok(true)
            },
        )
    }

    pub fn move_tile(
        &self,
        file: &str,
        folder: Option<&str>,
        source: &str,
        target: &str,
        after: bool,
    ) -> Result<bool> {
        if same_key(source, target) {
            return Ok(false);
        }
        fn reorder_slice(rows: &mut Vec<StartNode>, source: &str, target: &str, after: bool) -> bool {
            let Some(old) = rows.iter().position(|r| same_key(&r.key, source)) else {
                return false;
            };
            let Some(anchor) = rows.iter().position(|r| same_key(&r.key, target)) else {
                return false;
            };
            let index = anchor - usize::from(old < anchor) + usize::from(after);
            if index == old {
                return false;
            }
            let item = rows.remove(old);
            rows.insert(index, item);
            true
        }

        self.edit_json_value(
            file,
            || Value::Array(Vec::new()),
            |val| {
                let mut nodes: Vec<StartNode> = serde_json::from_value(val.clone())?;
                let changed = match folder {
                    None | Some("") => reorder_slice(&mut nodes, source, target, after),
                    Some(folder_key) => {
                        let mut updated = false;
                        for node in &mut nodes {
                            if node.is_folder()
                                && same_key(&node.key, folder_key)
                                && let Some(children) = node.children.as_mut()
                                && reorder_slice(children, source, target, after)
                            {
                                updated = true;
                                break;
                            }
                        }
                        updated
                    }
                };
                if !changed {
                    return Ok(false);
                }
                *val = serde_json::to_value(nodes)?;
                Ok(true)
            },
        )
    }

    pub fn reconcile_app_screen(&self, installed: &[PinRow]) -> Result<bool> {
        if installed.is_empty() {
            return Ok(false);
        }
        self.edit_json_value(
            "apps-layout.json",
            || Value::Array(Vec::new()),
            |val| {
                let list: Vec<StartNode> = serde_json::from_value(val.clone())?;
                let known: HashSet<String> =
                    installed.iter().map(|a| a.key.to_lowercase()).collect();
                let leaves: usize = list
                    .iter()
                    .map(|n| {
                        if n.is_folder() {
                            n.children.as_ref().map_or(0, Vec::len)
                        } else {
                            1
                        }
                    })
                    .sum();
                let prune = known.len() * 2 >= leaves;
                let mut present = HashSet::new();
                let mut changed = false;

                let mut next = Vec::with_capacity(list.len());
                for mut node in list {
                    if node.is_folder() {
                        let children: Vec<StartNode> = node
                            .children
                            .take()
                            .unwrap_or_default()
                            .into_iter()
                            .filter(|child| {
                                let k = child.key.to_lowercase();
                                if prune && !known.contains(&k) {
                                    changed = true;
                                    false
                                } else {
                                    present.insert(k);
                                    true
                                }
                            })
                            .collect();
                        if children.is_empty() {
                            continue;
                        }
                        node.children = Some(children);
                        next.push(node);
                    } else {
                        let k = node.key.to_lowercase();
                        if prune && !known.contains(&k) {
                            changed = true;
                        } else {
                            present.insert(k);
                            next.push(node);
                        }
                    }
                }

                for app in installed {
                    if present.insert(app.key.to_lowercase()) {
                        next.push(node_from_pin(app));
                        changed = true;
                    }
                }
                if !changed {
                    return Ok(false);
                }
                *val = serde_json::to_value(next)?;
                Ok(true)
            },
        )
    }

    pub fn apply_groups(
        &self,
        prefix: &str,
        mut group_of: impl FnMut(&str) -> Option<String>,
        enabled: bool,
        minimum: usize,
    ) -> Result<bool> {
        self.edit_json_value(
            "apps-layout.json",
            || Value::Array(Vec::new()),
            |val| {
                let list: Vec<StartNode> = serde_json::from_value(val.clone())?;
                if list.is_empty() {
                    return Ok(false);
                }
                let mut rows = Vec::new();
                for node in &list {
                    if node.is_folder() && node.key.starts_with(prefix) {
                        if let Some(children) = &node.children {
                            rows.extend(children.iter().cloned());
                        }
                    } else {
                        rows.push(node.clone());
                    }
                }
                if enabled {
                    let mut groups: BTreeMap<String, (String, Vec<StartNode>)> = BTreeMap::new();
                    let mut row_group: Vec<Option<String>> = vec![None; rows.len()];
                    for (i, row) in rows.iter().enumerate() {
                        if row.is_folder() {
                            continue;
                        }
                        let Some(name) = group_of(&row.key) else {
                            continue;
                        };
                        if name.is_empty() {
                            continue;
                        }
                        let id = name.to_lowercase();
                        groups
                            .entry(id.clone())
                            .or_insert_with(|| (name, Vec::new()))
                            .1
                            .push(row.clone());
                        row_group[i] = Some(id);
                    }
                    let mut next = Vec::new();
                    let mut placed = HashSet::new();
                    for (i, row) in rows.into_iter().enumerate() {
                        let Some(id) = &row_group[i] else {
                            next.push(row);
                            continue;
                        };
                        let (display, children) = &groups[id];
                        if children.len() < minimum {
                            next.push(row);
                            continue;
                        }
                        if !placed.insert(id.clone()) {
                            continue;
                        }
                        next.push(StartNode {
                            key: folder_key(prefix, display),
                            name: Some(sanitize_folder_name(display)),
                            children: Some(children.clone()),
                            ..Default::default()
                        });
                    }
                    rows = next;
                }
                let next_val = serde_json::to_value(&rows)?;
                if next_val == *val {
                    return Ok(false);
                }
                *val = next_val;
                Ok(true)
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schemas::{DesktopWidgetSlot, IconRule, QuickSlot, QuickToggleOrder};

    #[test]
    fn existing_data_round_trip_preserves_unknown_keys_and_nulls() {
        let dir = tempfile::tempdir().unwrap();
        let store = DataStore::with_dirs(dir.path().join("Data"), dir.path().join("Native"));

        let settings_fixture = r#"{
            "UIVersion": 100,
            "DexDesktop": true,
            "FluidMotionSpeed": 110,
            "FluidSpeedPercent": 150,
            "PresetDesktopWallpaper": null,
            "CustomLegacyKey": {"nested": [1, 2, 3]}
        }"#;
        std::fs::create_dir_all(store.data_dir()).unwrap();
        std::fs::write(store.path_for("settings.json"), settings_fixture).unwrap();

        store.set_preference_bool("Hover", false).unwrap();
        let raw = store.load_value("settings.json").unwrap().unwrap();
        assert_eq!(raw["UIVersion"], 100);
        assert_eq!(raw["FluidSpeedPercent"], 150);
        assert_eq!(raw["PresetDesktopWallpaper"], Value::Null);
        assert_eq!(raw["CustomLegacyKey"]["nested"][1], 2);
        assert_eq!(raw["Hover"], false);

        let typed = store.load_settings().unwrap();
        assert!(!typed.hover);
        assert_eq!(typed.ui_version, 100);
        assert_eq!(typed.extra["FluidSpeedPercent"], 150);
    }

    #[test]
    fn corrupt_settings_json_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let store = DataStore::with_dirs(dir.path().join("Data"), dir.path().join("Native"));
        std::fs::create_dir_all(store.data_dir()).unwrap();
        let bad = b"{ not valid json !!!";
        std::fs::write(store.path_for("settings.json"), bad).unwrap();

        let err = store.set_preference_bool("Hover", false).unwrap_err();
        assert!(matches!(err, OtbError::CorruptData(_)));
        assert_eq!(
            std::fs::read(store.path_for("settings.json")).unwrap(),
            bad
        );
    }

    #[test]
    fn all_legacy_schemas_round_trip_losslessly() {
        let dir = tempfile::tempdir().unwrap();
        let store = DataStore::with_dirs(dir.path().join("Data"), dir.path().join("Native"));

        let app = PinRow {
            key: "Microsoft.Windows.Explorer".into(),
            name: Some("File Explorer".into()),
            app_id: Some("Microsoft.Windows.Explorer".into()),
            target: None,
            executable: Some("C:\\Windows\\explorer.exe".into()),
            hidden: false,
            extra: BTreeMap::from([("CustomPinTag".into(), Value::from(42))]),
        };
        store.set_dock_pinned(&app, true).unwrap();
        let pins: Vec<PinRow> = store.load_typed("dock-pins.json").unwrap().unwrap();
        assert_eq!(pins.len(), 1);
        assert_eq!(pins[0].extra["CustomPinTag"], 42);

        assert!(
            store
                .set_dock_order(&["a".into(), "b".into()], &["b".into(), "a".into()])
                .unwrap()
        );
        let layout: LayoutData = store.load_typed("layout.json").unwrap().unwrap();
        assert_eq!(layout.dock_apps, vec!["b", "a"]);

        assert!(store.set_start_pinned(&app, true).unwrap());
        assert!(store.is_start_pinned("microsoft.windows.explorer").unwrap());
        assert!(
            store
                .create_folder("start-pins.json", &app.key, "folder:abc")
                .unwrap()
        );
        assert!(
            store
                .rename_folder("start-pins.json", "folder:abc", "유틸리티")
                .unwrap()
        );
        assert!(
            store
                .extract_from_folder("start-pins.json", &app.key)
                .unwrap()
        );

        let widgets = vec![DesktopWidgetSlot {
            id: "w1".into(),
            key: "clock:2x2".into(),
            monitor: Some("@primary".into()),
            x: 24.0,
            y: 24.0,
            width: Some(180.0),
            height: Some(180.0),
            bare: false,
            color: Some("teal".into()),
            open: Some("app:clock".into()),
            extra: BTreeMap::from([("LegacySlotMeta".into(), Value::Bool(true))]),
        }];
        store.save_json("desktop-widgets.json", &widgets).unwrap();
        let widgets_back: Vec<DesktopWidgetSlot> =
            store.load_typed("desktop-widgets.json").unwrap().unwrap();
        assert_eq!(widgets_back, widgets);

        let icons = vec![IconRule {
            identity: "app.exe".into(),
            mode: 3,
            artwork_percent: 80,
            color: Some("#FF112233".into()),
            image_name: Some(format!("{}.png", "a".repeat(64))),
            extra: BTreeMap::new(),
        }];
        store.save_json("icons.json", &icons).unwrap();
        let icons_back: Vec<IconRule> = store.load_typed("icons.json").unwrap().unwrap();
        assert_eq!(icons_back, icons);

        let quick = vec![QuickSlot {
            key: "wifi".into(),
            x: 0,
            y: 0,
            columns: 2,
            rows: 1,
            hidden: false,
            extra: BTreeMap::new(),
        }];
        store.save_json("quick-layout-9.json", &quick).unwrap();
        let quick_back: Vec<QuickSlot> = store.load_typed("quick-layout-9.json").unwrap().unwrap();
        assert_eq!(quick_back, quick);

        let legacy_order: QuickToggleOrder =
            serde_json::from_str(r#"["mute","wifi"]"#).unwrap();
        assert!(matches!(legacy_order, QuickToggleOrder::LegacyArray(_)));
        let modern_order: QuickToggleOrder =
            serde_json::from_str(r#"{"Order":["mute"],"Outside":["buds"]}"#).unwrap();
        assert!(matches!(modern_order, QuickToggleOrder::Object { .. }));

        store
            .save_native_lines("badge-seen.txt", &["app1\t2".into()])
            .unwrap();
        assert_eq!(
            store.load_native_lines("badge-seen.txt").unwrap(),
            vec!["app1\t2"]
        );
    }

    #[test]
    fn set_start_pinned_checks_existing_inside_lock_and_skips_redundant_write() {
        let dir = tempfile::tempdir().unwrap();
        let store = DataStore::with_dirs(dir.path().join("Data"), dir.path().join("Native"));
        let app = PinRow {
            key: "App.Alpha".into(),
            name: Some("Alpha".into()),
            ..Default::default()
        };
        assert!(store.set_start_pinned(&app, true).unwrap());
        let before_bytes = std::fs::read(store.path_for("start-pins.json")).unwrap();

        // Already pinned -> returns Ok(false) and does not rewrite file.
        assert!(!store.set_start_pinned(&app, true).unwrap());
        assert_eq!(
            std::fs::read(store.path_for("start-pins.json")).unwrap(),
            before_bytes
        );

        // Unpin works, and unpinning again skips write.
        assert!(store.set_start_pinned(&app, false).unwrap());
        assert!(!store.set_start_pinned(&app, false).unwrap());
    }
}

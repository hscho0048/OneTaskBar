//! The installed apps read again as the C# app does (`native/src/system/CatalogRefresh.cpp`): on a worker thread with
//! COM, at most once a minute (at the start in replace mode and when all apps opens); the owner then writes the
//! catalog (`apps.json`), lets new apps join the app screen and gone ones leave it (`reconcile_app_screen`), and keeps
//! the Start-menu folders and the automatic folders when those settings are on. Every write goes through the data
//! store's locked atomic edit, only when the content differs, and not while the C# app runs.

use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use otb_storage::{CatalogApp, DataStore, PinRow};
use otb_system::app_catalog::InstalledApp;

/// Not read again sooner than this.
const AGAIN_AFTER: Duration = Duration::from_secs(60);

pub struct CatalogRefresh {
    store: DataStore,
    wake: otb_winrt::Waker,
    reading: Option<Receiver<Vec<InstalledApp>>>,
    read_at: Option<Instant>,
}

impl CatalogRefresh {
    pub fn new(store: DataStore, wake: otb_winrt::Waker) -> Self {
        Self { store, wake, reading: None, read_at: None }
    }

    /// Reads the installed apps again on a worker (`Refresh`), unless one is reading or the last read is under a
    /// minute old.
    pub fn refresh(&mut self) {
        if self.reading.is_some() || self.read_at.is_some_and(|t| t.elapsed() < AGAIN_AFTER) {
            return;
        }
        let (tx, rx) = channel();
        let wake = std::sync::Arc::clone(&self.wake);
        let spawned = std::thread::Builder::new().name("catalog".into()).spawn(move || {
            use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
            // SAFETY: COM for this worker only, undone before it ends.
            let ready = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
            let apps = otb_system::app_catalog::read_installed();
            if ready {
                // SAFETY: pairs the initialisation above.
                unsafe { CoUninitialize() };
            }
            let _ = tx.send(apps);
            wake();
        });
        match spawned {
            Ok(_) => self.reading = Some(rx),
            Err(e) => tracing::warn!("catalog thread: {e}"),
        }
    }

    /// Writes what a finished read found (`Apply`); true when a file changed (all apps reads its screen again).
    /// `windows_groups` and `auto_groups` are the GroupAppsByStartMenu and AutoFolderApps settings.
    pub fn take_applied(&mut self, windows_groups: bool, auto_groups: bool) -> bool {
        let Some(apps) = self.reading.as_ref().and_then(|rx| rx.try_recv().ok()) else { return false };
        self.reading = None;
        self.read_at = Some(Instant::now());
        if apps.is_empty() || !self.store.writable() {
            return false;
        }
        let rows: Vec<CatalogApp> = apps.iter().map(|a| CatalogApp { name: a.name.clone(), app_id: a.app_id.clone(), ..CatalogApp::default() }).collect();
        let installed: Vec<PinRow> = apps.iter().map(installed_row).collect();
        let note = |r: otb_core::Result<bool>, what: &str| match r {
            Ok(wrote) => wrote,
            Err(e) => {
                tracing::warn!(%e, what, "catalog change not saved");
                false
            }
        };
        let mut wrote = note(self.store.save_catalog(&rows), "catalog");
        wrote |= note(self.store.reconcile_app_screen(&installed), "app screen");
        if windows_groups {
            let folder_of = |key: &str| apps.iter().find(|a| a.app_id.eq_ignore_ascii_case(key)).map(|a| a.folder.clone()).filter(|f| !f.is_empty());
            wrote |= note(self.store.apply_groups("folder:windows:", folder_of, true, 1), "Start folders");
        }
        if auto_groups {
            let kind_of = |key: &str| apps.iter().find(|a| a.app_id.eq_ignore_ascii_case(key)).and_then(|a| otb_system::app_catalog::kind(&a.name, &a.app_id)).map(str::to_owned);
            wrote |= note(self.store.apply_groups("folder:auto:", kind_of, true, 3), "automatic folders");
        }
        tracing::info!(apps = apps.len(), in_start_folders = apps.iter().filter(|a| !a.folder.is_empty()).count(), wrote, "catalog");
        wrote
    }
}

/// `Catalog.Read`: a desktop app named by its path starts that file.
fn installed_row(app: &InstalledApp) -> PinRow {
    let path = (app.app_id.chars().nth(1) == Some(':') && std::path::Path::new(&app.app_id).is_file()).then(|| app.app_id.clone());
    PinRow { key: app.app_id.clone(), name: Some(app.name.clone()), app_id: Some(app.app_id.clone()), target: path.clone(), executable: path, ..PinRow::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_joins_the_app_screen_once_and_writes_nothing_when_unchanged() {
        let dir = tempfile::tempdir().expect("temp");
        let store = DataStore::with_dirs(dir.path().join("Data"), dir.path().join("Native"));
        let app = |name: &str, id: &str| InstalledApp { name: name.into(), app_id: id.into(), folder: String::new() };
        let mut refresh = CatalogRefresh::new(store.clone(), std::sync::Arc::new(|| {}));
        let found = vec![app("Alpha", "A.App!x"), app("Beta", "B.App!x")];
        let (tx, rx) = channel();
        tx.send(found).expect("send");
        refresh.reading = Some(rx);
        assert!(refresh.take_applied(false, false), "the first read writes the catalog and the screen");
        let layout: Vec<otb_storage::StartNode> = store.load_typed("apps-layout.json").expect("read").unwrap_or_default();
        assert!(layout.len() <= 2);
        let (tx, rx) = channel();
        tx.send(vec![app("Alpha", "A.App!x"), app("Beta", "B.App!x")]).expect("send");
        refresh.reading = Some(rx);
        assert!(!refresh.take_applied(false, false), "the same apps change nothing");
    }
}

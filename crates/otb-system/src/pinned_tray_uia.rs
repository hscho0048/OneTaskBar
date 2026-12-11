//! Reads the notification icons already pinned on Explorer's taskbar through UI Automation
//! (`native/src/system/PinnedTray.cpp`, `PinnedTrayRead.cpp`). It never opens the overflow, changes pinning,
//! installs a shell hook or registers another notification icon.
//!
//! An auto-hidden taskbar exposes no buttons to UI Automation (measured: none at all while it is down). A scan that
//! finds none on an offscreen taskbar keeps the last list ([`keep_previous`]); so with auto-hide the icons appear
//! once the taskbar has shown at least once. The real fix is the replace mode, which covers Explorer's taskbar in
//! place instead of hiding it.
//!
//! One MTA worker owns every COM object. UIA events only mark the state dirty; [`TrayMonitor`] decides when a
//! scan runs, so a hidden dock does no provider work and there is no 1 s polling.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::Instant;

use parking_lot::{Condvar, Mutex};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Ole::{SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement, IUIAutomationElement3,
    IUIAutomationInvokePattern, IUIAutomationLegacyIAccessiblePattern, IUIAutomationPropertyChangedEventHandler,
    IUIAutomationPropertyChangedEventHandler_Impl, IUIAutomationStructureChangedEventHandler,
    IUIAutomationStructureChangedEventHandler_Impl, StructureChangeType, TreeScope_Descendants, TreeScope_Element,
    TreeScope_Subtree, UIA_AutomationIdPropertyId, UIA_BoundingRectanglePropertyId, UIA_ButtonControlTypeId,
    UIA_ClassNamePropertyId, UIA_ControlTypePropertyId, UIA_InvokePatternId, UIA_IsOffscreenPropertyId,
    UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId, UIA_PROPERTY_ID,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetWindowRect, IsChild, IsWindow, PostMessageW, WM_APP, WM_CONTEXTMENU,
};
use windows::core::{Interface, Ref, Result as WinResult, implement, w};
use windows::Win32::System::Com::SAFEARRAY;

use crate::pinned_tray::{keep_previous, rematch, MAX_TRAY_BUTTONS, TrayMonitor, accept_tray_button, rect_contains, sort_by_taskbar_axis};
use crate::tray_pixels::{FrameCapture, TrayIconImage};

/// Posted to every subscribed window when the item list changed (`PinnedTraySource::kChanged`).
pub const PINNED_TRAY_CHANGED: u32 = WM_APP + 193;
const MAX_PENDING_COMMANDS: usize = 16;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PinnedTrayItem {
    pub key: String,
    pub name: String,
    pub image: TrayIconImage,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PinnedTrayCounters {
    pub scans: u32,
    pub captures: u32,
    pub publications: u32,
    pub actions: u32,
    pub rejected: u32,
}

struct State {
    stop: bool,
    dirty: bool,
    reroot: bool,
    pending_visible: Option<bool>,
    monitor: TrayMonitor,
    windows: Vec<isize>,
    items: Vec<PinnedTrayItem>,
    commands: VecDeque<(String, bool)>,
    counts: PinnedTrayCounters,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn mark_dirty(&self) {
        self.state.lock().dirty = true;
        self.wake.notify_one();
    }
}

fn post_changed(windows: &[isize]) {
    for &w in windows {
        // SAFETY: posting to a stale handle just fails.
        unsafe {
            let _ = PostMessageW(Some(HWND(w as *mut c_void)), PINNED_TRAY_CHANGED, WPARAM(0), LPARAM(0));
        }
    }
}

/// Handle to the worker; dropping it stops and joins the thread.
pub struct PinnedTraySource {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl PinnedTraySource {
    pub fn start() -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                stop: false,
                dirty: true,
                reroot: false,
                pending_visible: None,
                monitor: TrayMonitor::default(),
                windows: Vec::new(),
                items: Vec::new(),
                commands: VecDeque::new(),
                counts: PinnedTrayCounters::default(),
            }),
            wake: Condvar::new(),
        });
        let worker_shared = Arc::clone(&shared);
        let worker = std::thread::Builder::new().name("otb-pinned-tray".into()).spawn(move || run(&worker_shared)).ok();
        Self { shared, worker }
    }

    pub fn subscribe(&self, hwnd: usize) {
        {
            let mut st = self.shared.state.lock();
            if !st.windows.contains(&(hwnd as isize)) {
                st.windows.push(hwnd as isize);
            }
            st.dirty = true;
        }
        self.shared.wake.notify_one();
        post_changed(&[hwnd as isize]);
    }

    pub fn unsubscribe(&self, hwnd: usize) {
        self.shared.state.lock().windows.retain(|w| *w != hwnd as isize);
    }

    /// The dock calls this when it shows or hides; a hidden dock costs no scans or captures.
    pub fn set_host_visible(&self, visible: bool) {
        self.shared.state.lock().pending_visible = Some(visible);
        self.shared.wake.notify_one();
    }

    /// Re-reads the taskbar root and every button (call after `TaskbarCreated`).
    pub fn invalidate(&self) {
        {
            let mut st = self.shared.state.lock();
            st.reroot = true;
            st.dirty = true;
        }
        self.shared.wake.notify_one();
    }

    pub fn items(&self) -> Vec<PinnedTrayItem> {
        self.shared.state.lock().items.clone()
    }

    /// Queues a click (`context == false`) or context menu on the item with `key`; at most 16 wait.
    pub fn invoke(&self, key: &str, context: bool) {
        {
            let mut st = self.shared.state.lock();
            if st.commands.len() >= MAX_PENDING_COMMANDS {
                return;
            }
            st.commands.push_back((key.to_owned(), context));
        }
        self.shared.wake.notify_one();
    }

    pub fn counts(&self) -> PinnedTrayCounters {
        self.shared.state.lock().counts
    }
}

impl Drop for PinnedTraySource {
    fn drop(&mut self) {
        self.shared.state.lock().stop = true;
        self.shared.wake.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[implement(IUIAutomationStructureChangedEventHandler, IUIAutomationPropertyChangedEventHandler)]
struct Events {
    owner: Weak<Shared>,
}

impl IUIAutomationStructureChangedEventHandler_Impl for Events_Impl {
    fn HandleStructureChangedEvent(
        &self,
        _sender: Ref<'_, IUIAutomationElement>,
        _change: StructureChangeType,
        _runtime_id: *const SAFEARRAY,
    ) -> WinResult<()> {
        if let Some(shared) = self.owner.upgrade() {
            shared.mark_dirty();
        }
        Ok(())
    }
}

impl IUIAutomationPropertyChangedEventHandler_Impl for Events_Impl {
    fn HandlePropertyChangedEvent(
        &self,
        _sender: Ref<'_, IUIAutomationElement>,
        _property: UIA_PROPERTY_ID,
        _value: &VARIANT,
    ) -> WinResult<()> {
        if let Some(shared) = self.owner.upgrade() {
            shared.mark_dirty();
        }
        Ok(())
    }
}

struct Entry {
    item: PinnedTrayItem,
    element: IUIAutomationElement,
    bounds: RECT,
    hash: u64,
}

fn same_rect(a: &RECT, b: &RECT) -> bool {
    a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom
}

/// "a:b:c:" built from the element's runtime id (`PinnedTrayRead.cpp:17-30`).
fn identity(element: &IUIAutomationElement) -> String {
    // SAFETY: the SAFEARRAY is owned by us until `SafeArrayDestroy`.
    unsafe {
        let Ok(psa) = element.GetRuntimeId() else {
            return String::new();
        };
        if psa.is_null() {
            return String::new();
        }
        let mut key = String::new();
        let begin = SafeArrayGetLBound(psa, 1).unwrap_or(0);
        let end = SafeArrayGetUBound(psa, 1).unwrap_or(-1);
        for i in begin..=end {
            let mut value = 0i32;
            if SafeArrayGetElement(psa, &i, (&raw mut value).cast()).is_ok() {
                key.push_str(&value.to_string());
                key.push(':');
            }
        }
        let _ = SafeArrayDestroy(psa);
        key
    }
}

fn label(element: &IUIAutomationElement) -> String {
    // SAFETY: plain property read.
    unsafe { element.CurrentName() }.map(|b| b.to_string()).unwrap_or_default()
}

/// The pinned tray buttons, and whether the taskbar itself is offscreen (auto-hidden).
fn read_entries(automation: &IUIAutomation, window: HWND) -> (Vec<Entry>, bool) {
    let read = || -> WinResult<(Vec<Entry>, bool)> {
        // SAFETY: UIA calls on the worker's MTA with live COM objects and initialised out-values.
        unsafe {
            let root = automation.ElementFromHandle(window)?;
            let condition =
                automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_ButtonControlTypeId.0))?;
            let cache = automation.CreateCacheRequest()?;
            for property in [
                UIA_NamePropertyId,
                UIA_AutomationIdPropertyId,
                UIA_ClassNamePropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_IsOffscreenPropertyId,
            ] {
                cache.AddProperty(property)?;
            }
            let all = root.FindAllBuildCache(TreeScope_Descendants, &condition, &cache)?;
            let root_offscreen = root.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false);
            let mut root_box = RECT::default();
            let _ = GetWindowRect(window, &mut root_box);
            let classic = FindWindowExW(Some(window), None, w!("TrayNotifyWnd"), None).ok().and_then(|h| {
                let mut r = RECT::default();
                GetWindowRect(h, &mut r).ok().map(|()| r)
            });
            let count = all.Length().unwrap_or(0).max(0) as usize;
            let mut result = Vec::new();
            for i in 0..count.min(MAX_TRAY_BUTTONS) {
                let Ok(element) = all.GetElement(i as i32) else {
                    continue;
                };
                let id = element.CachedAutomationId().map(|b| b.to_string()).unwrap_or_default();
                let class = element.CachedClassName().map(|b| b.to_string()).unwrap_or_default();
                let away = element.CachedIsOffscreen().map(|b| b.as_bool()).unwrap_or(false);
                let bounds = element.CachedBoundingRectangle().unwrap_or_default();
                if !accept_tray_button(&id, &class, &bounds, away, &root_box, root_offscreen, classic.as_ref()) {
                    continue;
                }
                let runtime = identity(&element);
                if runtime.is_empty() {
                    continue;
                }
                let name = element.CachedName().map(|b| b.to_string()).unwrap_or_default();
                result.push(Entry {
                    item: PinnedTrayItem { key: format!("{runtime}|{name}"), name, image: TrayIconImage::default() },
                    element,
                    bounds,
                    hash: 0,
                });
            }
            sort_by_taskbar_axis(&mut result, &root_box, |e| e.bounds);
            Ok((result, root_offscreen))
        }
    };
    read().unwrap_or_default()
}

/// Click or context menu on a still-valid button (`PinnedTrayRead.cpp:112-152`).
fn activate(automation: &IUIAutomation, entry: &Entry, root: HWND, context: bool) -> bool {
    // SAFETY: UIA/Win32 calls on live handles; every failure maps to `false`.
    unsafe {
        let element = &entry.element;
        if !IsWindow(Some(root)).as_bool() || format!("{}|{}", identity(element), label(element)) != entry.item.key {
            return false;
        }
        let enabled = element.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false);
        let Ok(away) = element.CurrentIsOffscreen().map(|b| b.as_bool()) else {
            return false;
        };
        let (Ok(bounds), mut root_box) = (element.CurrentBoundingRectangle(), RECT::default()) else {
            return false;
        };
        if !enabled || GetWindowRect(root, &mut root_box).is_err() || !rect_contains(&root_box, &bounds) {
            return false;
        }
        if away {
            // A hidden child is stale. A whole taskbar parked off-screen by auto-hide still owns its pins.
            let parent_away = automation
                .ElementFromHandle(root)
                .and_then(|p| p.CurrentIsOffscreen())
                .map(|b| b.as_bool())
                .unwrap_or(false);
            if !parent_away {
                return false;
            }
        }
        let child = element.CurrentNativeWindowHandle().unwrap_or_default();
        if context {
            if let Ok(menu) = element.cast::<IUIAutomationElement3>()
                && menu.ShowContextMenu().is_ok()
            {
                return true;
            }
            if !child.0.is_null() && child != root && IsChild(root, child).as_bool() {
                let at = ((bounds.top + bounds.bottom) / 2) << 16 | (((bounds.left + bounds.right) / 2) & 0xFFFF);
                return PostMessageW(Some(child), WM_CONTEXTMENU, WPARAM(child.0 as usize), LPARAM(at as isize)).is_ok();
            }
            return false;
        }
        if let Ok(invoke) = element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
            return invoke.Invoke().is_ok();
        }
        element
            .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
            .is_ok_and(|legacy| legacy.DoDefaultAction().is_ok())
    }
}

fn create_automation() -> Option<IUIAutomation> {
    // SAFETY: in-proc COM activation on an initialised apartment.
    unsafe {
        let automation: Option<IUIAutomation> =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok().or_else(|| {
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()
            });
        if let Some(a) = &automation
            && let Ok(limits) = a.cast::<IUIAutomation2>()
        {
            let _ = limits.SetConnectionTimeout(750);
            let _ = limits.SetTransactionTimeout(1000);
        }
        automation
    }
}

fn run(shared: &Arc<Shared>) {
    // SAFETY: balanced with `CoUninitialize` below, only when initialisation succeeded.
    let init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    worker(shared);
    if init.is_ok() {
        // SAFETY: every COM object of `worker` is dropped by now.
        unsafe { CoUninitialize() };
    }
}

/// Properties watched for change events. Only scalar ones: windows-rs 0.62 passes the event's `VARIANT newValue` to
/// the implementation by value and drops (clears) it, while UI Automation clears its own copy too. A heap value
/// (BoundingRectangle's SAFEARRAY, Name's BSTR) is then freed twice: `STATUS_HEAP_CORRUPTION` as soon as an
/// auto-hidden taskbar slid in. Moves and renames are picked up by structure events and the fallback scan instead.
/// Limit: an icon that only moves, with no structure event, is captured at its old bounds until the next scan, so its
/// picture may briefly take part of a neighbour (tray reorders normally do send structure events).
const WATCHED_ROOT: [UIA_PROPERTY_ID; 1] = [UIA_IsOffscreenPropertyId];
const WATCHED_ITEM: [UIA_PROPERTY_ID; 1] = [UIA_IsOffscreenPropertyId];

fn register_handlers(automation: &IUIAutomation, root: Option<&IUIAutomationElement>, entries: &[Entry], events: &EventsHandler) {
    // SAFETY: handler registration with live elements and a live handler object.
    unsafe {
        let _ = automation.RemoveAllEventHandlers();
        let Some(root) = root else {
            return;
        };
        let _ = automation.AddStructureChangedEventHandler(root, TreeScope_Subtree, None, &events.structure);
        let _ = automation.AddPropertyChangedEventHandlerNativeArray(root, TreeScope_Element, None, &events.property, &WATCHED_ROOT);
        // Per icon only, so app titles and the Windows clock never trigger a full notification-area scan.
        for entry in entries {
            let _ = automation.AddPropertyChangedEventHandlerNativeArray(
                &entry.element,
                TreeScope_Element,
                None,
                &events.property,
                &WATCHED_ITEM,
            );
        }
    }
}

struct EventsHandler {
    structure: IUIAutomationStructureChangedEventHandler,
    property: IUIAutomationPropertyChangedEventHandler,
}

fn worker(shared: &Arc<Shared>) {
    let Some(automation) = create_automation() else {
        return;
    };
    let structure: IUIAutomationStructureChangedEventHandler = Events { owner: Arc::downgrade(shared) }.into();
    let Ok(property) = structure.cast::<IUIAutomationPropertyChangedEventHandler>() else {
        return;
    };
    let handler = EventsHandler { structure, property };
    let mut capture = FrameCapture::default();
    let mut source = HWND::default();
    let mut root: Option<IUIAutomationElement> = None;
    let mut entries: Vec<Entry> = Vec::new();

    loop {
        let wait = {
            let mut st = shared.state.lock();
            loop {
                if st.stop {
                    break None;
                }
                let now = Instant::now();
                if let Some(v) = st.pending_visible.take() {
                    st.monitor.set_host_visible(v, now);
                }
                if std::mem::take(&mut st.dirty) {
                    st.monitor.notify_uia_event(now);
                }
                if !st.commands.is_empty() || st.reroot || st.monitor.should_refresh(now) {
                    break Some((std::mem::take(&mut st.commands), std::mem::take(&mut st.reroot), st.monitor.host_visible()));
                }
                match st.monitor.next_deadline() {
                    Some(deadline) => {
                        shared.wake.wait_until(&mut st, deadline);
                    }
                    None => shared.wake.wait(&mut st),
                }
            }
        };
        let Some((commands, reroot, visible)) = wait else {
            break;
        };

        // SAFETY: plain window lookup.
        let current = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.unwrap_or_default();
        if current != source || reroot {
            root = None;
            entries.clear();
            source = current;
            if !source.0.is_null() {
                // SAFETY: UIA lookup on a live window handle.
                root = unsafe { automation.ElementFromHandle(source) }.ok();
            }
            register_handlers(&automation, root.as_ref(), &entries, &handler);
            shared.state.lock().monitor.notify_uia_event(Instant::now());
        }

        let scan = visible && !source.0.is_null() && shared.state.lock().monitor.should_refresh(Instant::now());
        if scan {
            let (mut next, hidden) = read_entries(&automation, source);
            // An auto-hidden taskbar exposes no buttons: keep the last list (and pictures) instead of emptying it.
            if keep_previous(hidden, next.len()) {
                let mut st = shared.state.lock();
                st.monitor.mark_refreshed(Instant::now());
                st.counts.scans += 1;
            } else {
                for entry in &mut next {
                    if let Some(old) = entries.iter().find(|o| o.item.key == entry.item.key) {
                        entry.item.image = old.item.image.clone();
                        if same_rect(&old.bounds, &entry.bounds) {
                            entry.hash = old.hash;
                        }
                    }
                }
                entries = next;
                register_handlers(&automation, root.as_ref(), &entries, &handler);
                let mut captured = false;
                if !entries.is_empty() && capture.read(source) {
                    captured = true;
                    for entry in &mut entries {
                        let hash = capture.frame.hash(&entry.bounds);
                        if hash != 0 && hash != entry.hash {
                            let image = capture.frame.extract(&entry.bounds);
                            // A transient empty capture must not turn an existing status icon blank.
                            if image.width != 0 {
                                entry.item.image = image;
                                entry.hash = hash;
                            }
                        }
                    }
                }
                let mut st = shared.state.lock();
                st.monitor.mark_refreshed(Instant::now());
                st.counts.scans += 1;
                st.counts.captures += u32::from(captured);
            }
        }

        for (key, context) in commands {
            // The key as the dock saw it; a taskbar that was hidden rebuilds its buttons with new runtime ids, so the
            // click is matched again by name and place in the published list (not yet replaced at this point).
            let old_index = shared.state.lock().items.iter().position(|i| i.key == key).unwrap_or(usize::MAX);
            let keys: Vec<&str> = entries.iter().map(|e| e.item.key.as_str()).collect();
            let acted = rematch(&key, old_index, &keys).is_some_and(|i| activate(&automation, &entries[i], source, context));
            let mut st = shared.state.lock();
            if acted {
                st.counts.actions += 1;
            } else {
                st.counts.rejected += 1;
            }
        }

        if visible || source.0.is_null() {
            let mut st = shared.state.lock();
            let changed = st.items.len() != entries.len() || st.items.iter().zip(&entries).any(|(a, e)| *a != e.item);
            if changed {
                st.items = entries.iter().map(|e| e.item.clone()).collect();
                st.counts.publications += 1;
                let windows = st.windows.clone();
                drop(st);
                post_changed(&windows);
            }
        }
    }
    // SAFETY: drops the registrations before the COM objects go away.
    unsafe {
        let _ = automation.RemoveAllEventHandlers();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Reads the real Explorer taskbar; run locally with `cargo test -p otb-system -- --ignored pinned_tray_uia`.
    #[test]
    #[ignore = "needs a running Explorer taskbar"]
    fn reads_the_live_taskbar() {
        let source = PinnedTraySource::start();
        source.set_host_visible(true);
        let until = Instant::now() + Duration::from_secs(8);
        while source.counts().scans == 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        let counts = source.counts();
        println!("counts={counts:?}");
        for item in source.items() {
            println!("{:?} {}x{}", item.name, item.image.width, item.image.height);
        }
        assert!(counts.scans >= 1, "no scan within 8 s");
    }

    /// Regression for the double-freed `VARIANT` (see `WATCHED_ROOT`): only properties whose values hold no heap
    /// memory may be watched.
    #[test]
    fn watched_properties_carry_no_heap_values() {
        let heap = [UIA_NamePropertyId, UIA_BoundingRectanglePropertyId, UIA_AutomationIdPropertyId, UIA_ClassNamePropertyId];
        for id in WATCHED_ROOT.iter().chain(WATCHED_ITEM.iter()) {
            assert!(!heap.contains(id), "{id:?} carries a BSTR or SAFEARRAY");
        }
    }

    #[test]
    fn source_starts_and_drops_cleanly_while_hidden() {
        let source = PinnedTraySource::start();
        source.invoke("missing", false);
        assert_eq!(source.counts().scans, 0, "a hidden dock never scans");
        drop(source);
    }
}

#[cfg(test)]
mod diagnosis {
    use super::*;
    use crate::pinned_tray::{is_pinned_tray_peer, rect_contains};
    use windows::Win32::UI::Accessibility::{CUIAutomation8, TreeScope_Descendants};

    /// For 20 s, prints once a second how many buttons the taskbar exposes and how many pinned tray icons the
    /// source holds, so revealing an auto-hidden taskbar (pointer to the screen edge) shows whether it rescans.
    /// Run with `cargo test -p otb-system watch_live_tray -- --ignored --nocapture`.
    #[test]
    #[ignore = "reads the live Explorer taskbar for 20 s"]
    fn watch_live_tray() {
        let _com = otb_winrt::ComApartment::mta();
        let source = PinnedTraySource::start();
        source.set_host_visible(true);
        let mut detailed = false;
        for second in 1..=20 {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let counts = source.counts();
            let summary = diagnose_once(false);
            println!("{second:>2}s: icons={} scans={} captures={} | {summary}", source.items().len(), counts.scans, counts.captures);
            // The first time the taskbar shows buttons, list them once (ids, classes, bounds).
            if !detailed && !summary.contains(" buttons=0 ") {
                detailed = true;
                diagnose_once(true);
            }
        }
    }

    /// Why each button of the live taskbar was kept or dropped (`read_entries`' filter), with the taskbar's state.
    /// Read-only; run with `cargo test -p otb-system diagnose_live_tray -- --ignored --nocapture`.
    #[test]
    #[ignore = "reads the live Explorer taskbar"]
    fn diagnose_live_tray() {
        let _com = otb_winrt::ComApartment::mta();
        println!("{}", diagnose_once(true));
    }

    /// Parent and grandparent (control view) as `id/class > id/class`.
    fn ancestry(automation: &IUIAutomation, element: &IUIAutomationElement) -> String {
        // SAFETY: read-only tree walk on live elements.
        unsafe {
            let Ok(walker) = automation.ControlViewWalker() else { return String::new() };
            let mut out = Vec::new();
            let mut at = element.clone();
            for _ in 0..2 {
                let Ok(parent) = walker.GetParentElement(&at) else { break };
                let id = parent.CurrentAutomationId().map(|b| b.to_string()).unwrap_or_default();
                let class = parent.CurrentClassName().map(|b| b.to_string()).unwrap_or_default();
                out.push(format!("{id}/{class}"));
                at = parent;
            }
            out.join(" > ")
        }
    }

    /// One read of the live taskbar with the filter's verdicts; `verbose` lists each pinned tray candidate.
    fn diagnose_once(verbose: bool) -> String {
        // SAFETY: read-only UIA and window queries on live handles.
        unsafe {
            let window = FindWindowW(w!("Shell_TrayWnd"), None).expect("taskbar window");
            let automation: IUIAutomation =
                windows::Win32::System::Com::CoCreateInstance(&CUIAutomation8, None, windows::Win32::System::Com::CLSCTX_INPROC_SERVER)
                    .expect("UIA");
            let root = automation.ElementFromHandle(window).expect("root");
            let condition = automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(UIA_ButtonControlTypeId.0)).expect("cond");
            let all = root.FindAll(TreeScope_Descendants, &condition).expect("find");
            let root_offscreen = root.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false);
            let mut root_box = RECT::default();
            let _ = GetWindowRect(window, &mut root_box);
            let classic = FindWindowExW(Some(window), None, w!("TrayNotifyWnd"), None).ok().and_then(|h| {
                let mut r = RECT::default();
                GetWindowRect(h, &mut r).ok().map(|()| r)
            });
            let visible = windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(window).as_bool();
            if verbose {
                println!("taskbar rect={root_box:?} visible={visible} root_offscreen={root_offscreen} classic={classic:?}");
            }
            let count = all.Length().unwrap_or(0);
            let (mut peers, mut not_peer, mut offscreen, mut outside, mut kept) = (0, 0, 0, 0, 0);
            for i in 0..count {
                let Ok(e) = all.GetElement(i) else { continue };
                let id = e.CurrentAutomationId().map(|b| b.to_string()).unwrap_or_default();
                let class = e.CurrentClassName().map(|b| b.to_string()).unwrap_or_default();
                let away = e.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false);
                let bounds = e.CurrentBoundingRectangle().unwrap_or_default();
                let in_classic = classic.is_some_and(|c| rect_contains(&c, &bounds));
                if !is_pinned_tray_peer(&id, &class, in_classic) {
                    if verbose {
                        println!("  other id={id:?} class={class:?} name={:?} bounds={bounds:?} | {}", e.CurrentName().map(|b| b.to_string()).unwrap_or_default(), ancestry(&automation, &e));
                    }
                    not_peer += 1;
                    continue;
                }
                peers += 1;
                let reason = if !root_offscreen && away {
                    offscreen += 1;
                    "offscreen"
                } else if !rect_contains(&root_box, &bounds) {
                    outside += 1;
                    "outside-root"
                } else {
                    kept += 1;
                    "kept"
                };
                if verbose {
                    println!("  peer class={class} offscreen={away} bounds={bounds:?} -> {reason} | {}", ancestry(&automation, &e));
                }
            }
            format!("root_offscreen={root_offscreen} buttons={count} not_peer={not_peer} peers={peers} offscreen={offscreen} outside_root={outside} kept={kept}")
        }
    }
}

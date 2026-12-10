//! Single snapshot dispatcher & RAII registration tokens for popup dismissal (`native/src/ui/OutsideClick.h`, §6.2 #18).
//!
//! Replaces `OutsideClick.h:35-54`'s raw global `std::vector<OutsideClick*>` hook vector with
//! an owned `OutsideClickManager` + `Rc<RefCell<...>>` snapshot iteration and automatic RAII cleanup.

use std::cell::RefCell;
use std::rc::Rc;

use otb_core::{Point, Rect};

type KeepAreaFn = Box<dyn Fn(Point) -> bool>;
type DismissFn = Box<dyn FnMut()>;

struct RegistrationEntry {
    id: u64,
    bounds: Rect,
    visible: bool,
    keep_area: Option<KeepAreaFn>,
    on_dismiss: DismissFn,
}

struct ManagerInner {
    next_id: u64,
    entries: Vec<RegistrationEntry>,
}

/// Owned coordinator for popup outside-click dismissal (one dispatcher, no global static hooks).
#[derive(Clone)]
pub struct OutsideClickManager {
    inner: Rc<RefCell<ManagerInner>>,
}

impl Default for OutsideClickManager {
    fn default() -> Self {
        Self::new()
    }
}

/// RAII token that unregisters the popup automatically on `Drop`.
pub struct OutsideClickToken {
    id: u64,
    inner: Rc<RefCell<ManagerInner>>,
}

impl Drop for OutsideClickToken {
    fn drop(&mut self) {
        let mut guard = self.inner.borrow_mut();
        guard.entries.retain(|e| e.id != self.id);
    }
}

impl OutsideClickManager {
    pub fn new() -> Self {
        Self {
            inner: Rc::new(RefCell::new(ManagerInner {
                next_id: 1,
                entries: Vec::new(),
            })),
        }
    }

    #[inline]
    pub fn active_count(&self) -> usize {
        self.inner.borrow().entries.len()
    }

    /// Registers a popup target and returns an RAII `OutsideClickToken`.
    pub fn register(
        &self,
        bounds: Rect,
        visible: bool,
        keep_area: Option<KeepAreaFn>,
        on_dismiss: DismissFn,
    ) -> OutsideClickToken {
        let mut guard = self.inner.borrow_mut();
        let id = guard.next_id;
        guard.next_id += 1;
        guard.entries.push(RegistrationEntry {
            id,
            bounds,
            visible,
            keep_area,
            on_dismiss,
        });
        OutsideClickToken {
            id,
            inner: Rc::clone(&self.inner),
        }
    }

    pub fn set_bounds(&self, token: &OutsideClickToken, bounds: Rect, visible: bool) {
        let mut guard = self.inner.borrow_mut();
        if let Some(entry) = guard.entries.iter_mut().find(|e| e.id == token.id) {
            entry.bounds = bounds;
            entry.visible = visible;
        }
    }

    /// Dispatches a screen click at `at` across a snapshot of currently registered targets.
    ///
    /// Returns how many popups received a dismiss notification. Callbacks may safely drop tokens or
    /// register new popups during dispatch without iterator invalidation or `RefCell` borrow panics.
    pub fn dispatch_click(&self, at: Point) -> usize {
        let candidate_ids: Vec<u64> = {
            let guard = self.inner.borrow();
            guard
                .entries
                .iter()
                .filter(|entry| {
                    if !entry.visible || entry.bounds.contains(at) {
                        return false;
                    }
                    if let Some(keep) = &entry.keep_area
                        && keep(at)
                    {
                        return false;
                    }
                    true
                })
                .map(|e| e.id)
                .collect()
        };

        let mut dismissed = 0usize;
        for id in candidate_ids {
            // Take the callback temporarily out or replace with a dummy? Moving via `Option` isn't needed
            // if we extract & put back around call — even safer: move callbacks or check existence after.
            // Wait: if callback drops *its own* token inside `on_dismiss`, putting it back into `entries`
            // would resurrect it! Instead, swap `on_dismiss` with a placeholder, release borrow, call it,
            // and only restore if `id` is still registered!
            let mut cb_opt = {
                let mut guard = self.inner.borrow_mut();
                guard
                    .entries
                    .iter_mut()
                    .find(|e| e.id == id)
                    .map(|entry| std::mem::replace(&mut entry.on_dismiss, Box::new(|| {})))
            };
            if let Some(ref mut cb) = cb_opt {
                cb();
                dismissed += 1;
            }
            if let Some(cb) = cb_opt {
                let mut guard = self.inner.borrow_mut();
                if let Some(entry) = guard.entries.iter_mut().find(|e| e.id == id) {
                    entry.on_dismiss = cb;
                }
            }
        }
        dismissed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn raii_token_unregisters_on_drop_and_dispatch_tolerates_self_drop() {
        let mgr = OutsideClickManager::new();
        let dismissed = Rc::new(Cell::new(0u32));
        let token_slot: Rc<RefCell<Option<OutsideClickToken>>> = Rc::new(RefCell::new(None));

        let dismissed_cb = Rc::clone(&dismissed);
        let slot_cb = Rc::clone(&token_slot);
        let tok = mgr.register(
            Rect::from_xywh(10.0, 10.0, 100.0, 100.0),
            true,
            Some(Box::new(|pt| Rect::from_xywh(0.0, 0.0, 40.0, 40.0).contains(pt))),
            Box::new(move || {
                dismissed_cb.set(dismissed_cb.get() + 1);
                // Dropping our own token mid-dispatch must not panic or resurrect!
                *slot_cb.borrow_mut() = None;
            }),
        );
        *token_slot.borrow_mut() = Some(tok);
        assert_eq!(mgr.active_count(), 1);

        // Inside popup bounds -> not dismissed.
        assert_eq!(mgr.dispatch_click(Point::new(50.0, 50.0)), 0);
        // Inside keep area -> not dismissed.
        assert_eq!(mgr.dispatch_click(Point::new(5.0, 5.0)), 0);
        // Outside both -> dismissed and token dropped during callback.
        assert_eq!(mgr.dispatch_click(Point::new(300.0, 300.0)), 1);
        assert_eq!(dismissed.get(), 1);
        assert_eq!(mgr.active_count(), 0);
    }
}

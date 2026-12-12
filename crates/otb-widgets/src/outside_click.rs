//! Single snapshot dispatcher & RAII registration tokens for popup dismissal (`native/src/ui/OutsideClick.h`, §6.2 #18).
//!
//! Replaces `OutsideClick.h:35-54`'s raw global `std::vector<OutsideClick*>` hook vector with
//! an owned `OutsideClickManager` + `Rc<RefCell<...>>` snapshot iteration and automatic RAII cleanup.

use std::cell::RefCell;
use std::rc::Rc;

use otb_core::{Point, Rect};

type KeepAreaFn = Rc<dyn Fn(Point) -> bool>;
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
        keep_area: Option<Box<dyn Fn(Point) -> bool>>,
        on_dismiss: DismissFn,
    ) -> OutsideClickToken {
        let mut guard = self.inner.borrow_mut();
        let id = guard.next_id;
        guard.next_id += 1;
        guard.entries.push(RegistrationEntry {
            id,
            bounds,
            visible,
            keep_area: keep_area.map(Rc::from),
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
    /// Returns how many popups received a dismiss notification. Both `keep_area` and `on_dismiss`
    /// callbacks run with zero `RefCell` borrows held so they may safely register, hide, or drop
    /// tokens during dispatch.
    pub fn dispatch_click(&self, at: Point) -> usize {
        let snapshot: Vec<(u64, Rect, bool, Option<KeepAreaFn>)> = {
            let guard = self.inner.borrow();
            guard
                .entries
                .iter()
                .map(|e| (e.id, e.bounds, e.visible, e.keep_area.clone()))
                .collect()
        };

        let mut candidate_ids = Vec::new();
        for (id, bounds, visible, keep_opt) in snapshot {
            if !visible || bounds.contains(at) {
                continue;
            }
            if let Some(keep) = keep_opt
                && keep(at)
            {
                continue;
            }
            candidate_ids.push(id);
        }

        let mut dismissed = 0usize;
        for id in candidate_ids {
            // Re-verify registration and visibility immediately before invoking `on_dismiss` in case an
            // earlier callback hid or dropped this target; swap out the callback without holding a borrow
            // across invocation, and restore only if still present afterward.
            let mut cb_opt = {
                let mut guard = self.inner.borrow_mut();
                guard
                    .entries
                    .iter_mut()
                    .find(|e| e.id == id && e.visible)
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

    #[test]
    fn repro_keep_callback_can_register_and_drop_without_borrow_panic() {
        let mgr = OutsideClickManager::new();
        let mgr_cb = mgr.clone();
        let extra_token: Rc<RefCell<Option<OutsideClickToken>>> = Rc::new(RefCell::new(None));
        let extra_cb = Rc::clone(&extra_token);
        let dismissed_b = Rc::new(Cell::new(false));
        let dismissed_b_cb = Rc::clone(&dismissed_b);

        // Register target B that should be skipped if A drops/hides B inside keep or dismiss.
        let tok_b: Rc<RefCell<Option<OutsideClickToken>>> = Rc::new(RefCell::new(Some(mgr.register(
            Rect::from_xywh(10.0, 10.0, 20.0, 20.0),
            true,
            None,
            Box::new(move || dismissed_b_cb.set(true)),
        ))));
        let tok_b_drop = Rc::clone(&tok_b);

        let _tok_a = mgr.register(
            Rect::from_xywh(10.0, 10.0, 20.0, 20.0),
            true,
            Some(Box::new(move |_| {
                // Mutate OutsideClickManager inside keep callback: currently panics with BorrowMutError!
                let newly = mgr_cb.register(
                    Rect::from_xywh(500.0, 500.0, 10.0, 10.0),
                    true,
                    None,
                    Box::new(|| {}),
                );
                *extra_cb.borrow_mut() = Some(newly);
                *tok_b_drop.borrow_mut() = None;
                false
            })),
            Box::new(|| {}),
        );

        let count = mgr.dispatch_click(Point::new(200.0, 200.0));
        assert_eq!(count, 1, "B was dropped during A's keep callback so only A dismisses");
        assert!(!dismissed_b.get(), "dropped target B must not be dismissed");
        assert!(extra_token.borrow().is_some());
    }

    #[test]
    fn on_dismiss_callback_can_register_and_hide_or_drop_other_tokens() {
        let mgr = OutsideClickManager::new();
        let mgr_cb = mgr.clone();
        let extra: Rc<RefCell<Option<OutsideClickToken>>> = Rc::new(RefCell::new(None));
        let extra_cb = Rc::clone(&extra);
        let b_dismissed = Rc::new(Cell::new(false));
        let b_dismissed_cb = Rc::clone(&b_dismissed);

        let tok_b: Rc<RefCell<Option<OutsideClickToken>>> = Rc::new(RefCell::new(None));
        let tok_b_in_a = Rc::clone(&tok_b);

        // Register A before B so A's `on_dismiss` runs first and hides B before B is reached.
        let _tok_a = mgr.register(
            Rect::from_xywh(10.0, 10.0, 20.0, 20.0),
            true,
            None,
            Box::new(move || {
                *extra_cb.borrow_mut() = Some(mgr_cb.register(
                    Rect::from_xywh(300.0, 300.0, 20.0, 20.0),
                    true,
                    None,
                    Box::new(|| {}),
                ));
                if let Some(ref b) = *tok_b_in_a.borrow() {
                    mgr_cb.set_bounds(b, Rect::from_xywh(10.0, 10.0, 20.0, 20.0), false);
                }
            }),
        );
        *tok_b.borrow_mut() = Some(mgr.register(
            Rect::from_xywh(10.0, 10.0, 20.0, 20.0),
            true,
            None,
            Box::new(move || b_dismissed_cb.set(true)),
        ));

        let count = mgr.dispatch_click(Point::new(500.0, 500.0));
        assert_eq!(count, 1, "B was hidden by A's on_dismiss so B must be skipped");
        assert!(!b_dismissed.get());
        assert!(extra.borrow().is_some());
    }
}

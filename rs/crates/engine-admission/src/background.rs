//! Background model work that must give way to maintenance (sbstndalton/noevia#4179).
//!
//! A background consumer (the owner-account loop, later) registers each request it makes to the model
//! with [`Registry::register`] and stops the request when [`Background::preempted`] resolves. Front
//! maintenance (a preset reload, a calibration, a recovery: `model_maint::Maint::acquire*`) calls
//! [`Registry::preempt`] before it asks for its hold, so a consumer that is running stops at once
//! instead of making the hold wait or fail busy. [`Registry::pending_within`] tells a consumer that is
//! about to start whether maintenance asked a moment ago, so it does not begin a request it would have
//! to drop.
//!
//! Nothing registers today: with no registrant, [`Registry::preempt`] changes nothing but the time it
//! remembers, and no caller of anything else is affected. The registry holds no request text, only a
//! static label.
//!
//! Node's own gate has the same idea for requests that go through it (core
//! `inference-maintenance.cjs` `holdPending`, `onHoldPending`, `enterBackground`).

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::Instant;

struct Entry {
    id: u64,
    label: &'static str,
    tx: watch::Sender<bool>,
}

#[derive(Default)]
struct State {
    next: u64,
    live: Vec<Entry>,
    last_preempt: Option<Instant>,
}

/// The registry. Cheap to clone; every clone is the same table.
#[derive(Clone, Default)]
pub struct Registry {
    state: Arc<Mutex<State>>,
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registry")
            .field("active", &self.active())
            .finish_non_exhaustive()
    }
}

/// This process's one registry, the one front maintenance preempts.
pub fn global() -> &'static Registry {
    static ONE: OnceLock<Registry> = OnceLock::new();
    ONE.get_or_init(Registry::new)
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers one background request. Dropping the guard ends the registration. A request that
    /// begins while maintenance asked just before is **not** preempted by that earlier call: check
    /// [`Self::pending_within`] first.
    pub fn register(&self, label: &'static str) -> Background {
        let (tx, rx) = watch::channel(false);
        let mut state = self.lock();
        state.next = state.next.wrapping_add(1);
        let id = state.next;
        state.live.push(Entry { id, label, tx });
        drop(state);
        Background {
            id,
            registry: self.clone(),
            rx,
        }
    }

    /// Tells every registered request to stop, and remembers that maintenance asked. Returns how
    /// many were told. Synchronous, under the table's lock only.
    pub fn preempt(&self) -> usize {
        let mut state = self.lock();
        state.last_preempt = Some(Instant::now());
        for entry in &state.live {
            entry.tx.send_replace(true);
        }
        state.live.len()
    }

    /// Whether maintenance asked within `window`.
    pub fn pending_within(&self, window: Duration) -> bool {
        self.lock()
            .last_preempt
            .is_some_and(|at| at.elapsed() < window)
    }

    /// How many requests are registered.
    pub fn active(&self) -> usize {
        self.lock().live.len()
    }

    /// The labels of the registered requests, sorted (for a status line; never request text).
    pub fn labels(&self) -> Vec<&'static str> {
        let mut labels: Vec<&'static str> = self.lock().live.iter().map(|e| e.label).collect();
        labels.sort_unstable();
        labels
    }
}

/// One registered background request.
pub struct Background {
    id: u64,
    registry: Registry,
    rx: watch::Receiver<bool>,
}

impl Background {
    /// Whether maintenance has asked this request to stop.
    pub fn is_preempted(&self) -> bool {
        *self.rx.borrow()
    }

    /// Resolves when maintenance asks this request to stop (at once when it already has). Cancel-safe.
    pub async fn preempted(&self) {
        let mut rx = self.rx.clone();
        // The sender lives in the registry until this guard drops, so this cannot fail while we exist;
        // if it did, treat the request as preempted rather than let it run on.
        let _ = rx.wait_for(|asked| *asked).await;
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        let mut state = self.registry.lock();
        state.live.retain(|e| e.id != self.id);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn preempt_with_nobody_registered_only_remembers() {
        let r = Registry::new();
        assert_eq!(r.active(), 0);
        assert!(!r.pending_within(Duration::from_secs(60)));
        assert_eq!(r.preempt(), 0);
        assert!(r.pending_within(Duration::from_secs(60)));
        tokio::time::advance(Duration::from_secs(60)).await;
        assert!(!r.pending_within(Duration::from_secs(60)));
    }

    #[tokio::test]
    async fn a_registered_request_is_told_and_a_dropped_one_is_not_counted() {
        let r = Registry::new();
        let a = r.register("loop");
        let b = r.register("other");
        assert_eq!(r.active(), 2);
        assert_eq!(r.labels(), vec!["loop", "other"]);
        assert!(!a.is_preempted() && !b.is_preempted());
        drop(b);
        assert_eq!(r.active(), 1);
        assert_eq!(r.preempt(), 1);
        assert!(a.is_preempted());
        tokio::time::timeout(Duration::from_secs(1), a.preempted())
            .await
            .unwrap();
        drop(a);
        assert_eq!(r.active(), 0);
    }

    #[tokio::test]
    async fn preempted_waits_until_asked_and_a_clone_shares_the_table() {
        let r = Registry::new();
        let bg = r.register("loop");
        let waiting = tokio::spawn({
            let r = r.clone();
            async move {
                tokio::task::yield_now().await;
                r.preempt()
            }
        });
        tokio::time::timeout(Duration::from_secs(1), bg.preempted())
            .await
            .unwrap();
        assert_eq!(waiting.await.unwrap(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unasked_request_keeps_waiting() {
        let r = Registry::new();
        let bg = r.register("loop");
        let waited = tokio::time::timeout(Duration::from_secs(30), bg.preempted()).await;
        assert!(waited.is_err(), "nobody asked");
        assert!(!bg.is_preempted());
    }

    #[tokio::test]
    async fn a_request_registered_after_the_ask_is_not_preempted_by_it() {
        let r = Registry::new();
        r.preempt();
        let late = r.register("loop");
        assert!(!late.is_preempted());
        assert!(r.pending_within(Duration::from_secs(60)));
    }

    #[tokio::test]
    async fn preempted_is_cancel_safe_and_can_be_awaited_again() {
        let r = Registry::new();
        let bg = r.register("loop");
        // A wait that is dropped (a select arm that lost, a timeout) leaves the request still running.
        let dropped = tokio::time::timeout(Duration::from_millis(20), bg.preempted()).await;
        assert!(dropped.is_err());
        assert!(!bg.is_preempted());
        r.preempt();
        tokio::time::timeout(Duration::from_secs(1), bg.preempted())
            .await
            .unwrap();
        // And again: once asked, every later wait resolves at once.
        tokio::time::timeout(Duration::from_secs(1), bg.preempted())
            .await
            .unwrap();
    }

    #[test]
    fn the_global_registry_is_one_table() {
        assert!(std::ptr::eq(global(), global()));
    }
}

//! Search pacing (bounded queue) and per-host request pacing with backoff.
//!
//! - [`SearchPacer`] enforces a strict minimum interval between SearXNG queries (`>= 5 s` in
//!   production config) and refuses excess callers immediately when `max_queue` is full,
//!   returning a structured `Retry-After` duration.
//! - [`HostPacer`] enforces per-host minimum intervals, honors `robots.txt` `Crawl-delay` (when
//!   larger), respects the caller's request deadline (M4: fails fast without sleeping past
//!   deadline), and applies HTTP `429` backoff. The map is bounded to prevent unbounded memory
//!   growth from hostile callers.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAX_TRACKED_HOSTS: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimited {
    pub retry_after_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacerSnapshot {
    pub queued: usize,
    pub max_queue: usize,
    pub min_interval_ms: u64,
    pub next_slot_in_ms: u64,
}

struct SearchState {
    next_allowed: Instant,
    queued: usize,
}

/// Bounded queue pacing requests to SearXNG.
pub struct SearchPacer {
    min_interval: Duration,
    max_queue: usize,
    state: Mutex<SearchState>,
}

impl SearchPacer {
    pub fn new(min_interval: Duration, max_queue: usize) -> Self {
        Self {
            min_interval,
            max_queue: max_queue.max(1),
            state: Mutex::new(SearchState {
                next_allowed: Instant::now(),
                queued: 0,
            }),
        }
    }

    /// Reserves the next search slot or fails fast with [`RateLimited`] if the queue is full.
    pub fn reserve(&self) -> Result<Duration, RateLimited> {
        let now = Instant::now();
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if st.queued >= self.max_queue {
            let wait = st.next_allowed.saturating_duration_since(now);
            return Err(RateLimited {
                retry_after_ms: u64::try_from(wait.as_millis()).unwrap_or(u64::MAX).max(1),
            });
        }
        let scheduled = if st.next_allowed > now {
            st.next_allowed
        } else {
            now
        };
        let wait = scheduled.saturating_duration_since(now);
        st.next_allowed = scheduled + self.min_interval;
        st.queued = st.queued.saturating_add(1);
        Ok(wait)
    }

    /// Releases a previously reserved slot after waiting/executing.
    pub fn release(&self) {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        st.queued = st.queued.saturating_sub(1);
    }

    /// Reserves a slot and sleeps until its turn. Releases the queue counter if cancelled.
    pub async fn acquire(&self) -> Result<SearchPermit<'_>, RateLimited> {
        let wait = self.reserve()?;
        let permit = SearchPermit { pacer: self };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        Ok(permit)
    }

    pub fn snapshot(&self) -> PacerSnapshot {
        let now = Instant::now();
        let st = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let next_slot_in_ms =
            u64::try_from(st.next_allowed.saturating_duration_since(now).as_millis())
                .unwrap_or(u64::MAX);
        PacerSnapshot {
            queued: st.queued,
            max_queue: self.max_queue,
            min_interval_ms: u64::try_from(self.min_interval.as_millis()).unwrap_or(u64::MAX),
            next_slot_in_ms,
        }
    }
}

pub struct SearchPermit<'a> {
    pacer: &'a SearchPacer,
}

impl Drop for SearchPermit<'_> {
    fn drop(&mut self) {
        self.pacer.release();
    }
}

struct HostEntry {
    next_allowed: Instant,
    last_seen: Instant,
}

/// Per-host request pacer with bounded memory and explicit backoff support.
pub struct HostPacer {
    default_interval: Duration,
    max_hosts: usize,
    hosts: Mutex<HashMap<String, HostEntry>>,
}

impl HostPacer {
    pub fn new(default_interval: Duration) -> Self {
        Self::with_capacity(default_interval, MAX_TRACKED_HOSTS)
    }

    pub fn with_capacity(default_interval: Duration, max_hosts: usize) -> Self {
        Self {
            default_interval,
            max_hosts: max_hosts.max(1),
            hosts: Mutex::new(HashMap::new()),
        }
    }

    fn reserve_inner(
        &self,
        host: &str,
        crawl_delay: Option<Duration>,
        max_wait: Option<Duration>,
    ) -> Result<Duration, Duration> {
        let now = Instant::now();
        let key = host.to_ascii_lowercase();
        let interval = crawl_delay
            .unwrap_or(self.default_interval)
            .max(self.default_interval);
        let mut map = self
            .hosts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !map.contains_key(&key) && map.len() >= self.max_hosts {
            // Evict the least-recently-seen host to keep memory strictly bounded.
            if let Some(evict_key) = map
                .iter()
                .min_by_key(|(_, entry)| entry.last_seen)
                .map(|(k, _)| k.clone())
            {
                map.remove(&evict_key);
            }
        }
        let entry = map.entry(key).or_insert(HostEntry {
            next_allowed: now,
            last_seen: now,
        });
        entry.last_seen = now;
        let scheduled = if entry.next_allowed > now {
            entry.next_allowed
        } else {
            now
        };
        let wait = scheduled.saturating_duration_since(now);
        if let Some(limit) = max_wait {
            if wait > limit {
                // Fail fast without advancing next_allowed or sleeping past the caller deadline.
                return Err(wait);
            }
        }
        entry.next_allowed = scheduled + interval;
        Ok(wait)
    }

    /// Reserves the next allowed request time for `host`, returning the wait duration.
    /// Honors `crawl_delay` when greater than `default_interval`.
    pub fn reserve(&self, host: &str, crawl_delay: Option<Duration>) -> Duration {
        self.reserve_inner(host, crawl_delay, None)
            .unwrap_or(Duration::ZERO)
    }

    /// Sleeps until `host` may be requested next, failing fast if the required wait exceeds
    /// `max_wait` (respects caller request deadline).
    pub async fn wait_turn_within(
        &self,
        host: &str,
        crawl_delay: Option<Duration>,
        max_wait: Duration,
    ) -> Result<(), Duration> {
        let wait = self.reserve_inner(host, crawl_delay, Some(max_wait))?;
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        Ok(())
    }

    /// Sleeps until `host` may be requested next.
    pub async fn wait_turn(&self, host: &str, crawl_delay: Option<Duration>) {
        let wait = self.reserve(host, crawl_delay);
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }

    /// Applies an explicit backoff window (e.g. on HTTP `429 Retry-After`) to `host`.
    pub fn note_backoff(&self, host: &str, backoff: Duration) {
        let now = Instant::now();
        let key = host.to_ascii_lowercase();
        let capped = backoff.min(Duration::from_secs(300));
        let mut map = self
            .hosts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = map.entry(key).or_insert(HostEntry {
            next_allowed: now,
            last_seen: now,
        });
        entry.last_seen = now;
        let target = now + capped;
        if target > entry.next_allowed {
            entry.next_allowed = target;
        }
    }

    pub fn tracked_hosts(&self) -> usize {
        self.hosts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
}

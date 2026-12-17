//! Bounded concurrent execution for independent read-only tool calls within a single turn.
//!
//! Safety classification is strictly an explicit allowlist ([`PARALLEL_SAFE_TOOLS`]); any tool not
//! on the allowlist (mutating, side-effecting, or unknown/custom) defaults to sequential execution
//! in its original order and acts as a barrier between parallel segments. Even allowlisted tools
//! remain sequential if the turn classifies them as writes/edits/once-only, if the account policy
//! is anything other than `"allow"` (for example `"ask"` or `"block"`), if egress refuses them, or
//! if a duplicate call in the same batch should hit the per-turn result cache.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::FutureExt;
use futures_util::stream::{FuturesUnordered, StreamExt};
use tokio::sync::Semaphore;

use crate::host::{Host, Ran, ToolRun};

/// Default maximum number of independent read-only tool calls executed concurrently in a turn.
pub const DEFAULT_MAX_CONCURRENCY: usize = 4;

/// Default per-call wall-clock timeout for tool execution (15 minutes), shared with
/// `noevia-server`'s `TOOL_TIMEOUT` so batching never shortens tool deadlines.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Explicit allowlist of read-only, side-effect-free tools eligible for concurrent execution.
///
/// Any tool not present in this list defaults to sequential execution.
pub const PARALLEL_SAFE_TOOLS: &[&str] = &[
    // Core built-in read-only tools
    "get_current_time",
    "read_project_file",
    // Project documents (read-only)
    "project_list_files",
    "project_read_file",
    "project_search",
    // Offline Wikipedia (Kiwix, read-only)
    "wikipedia_search",
    "wikipedia_read",
    // Web search and fetch (read-only)
    "tavily_search",
    "tavily_extract",
    "tavily_research",
    "tavily_crawl",
    "tavily_map",
    "web_search",
    "web_fetch",
    "fetch_url",
    // Google Drive (read-only)
    "drive_search_files",
    "drive_read_file",
    "drive_get_metadata",
    "drive_list_recent",
    // Storage (read-only)
    "storage_list_folder",
    "storage_read_file",
    "storage_find_files",
    // Diary (read-only)
    "diary_read_today",
    "diary_read_month",
    "diary_list_months",
    // Schedule preview (read-only)
    "schedule_preview",
    // Nextcloud Notes (read-only)
    "nc_notes_search_notes",
    "nc_notes_get_note",
    "nc_notes_get_attachment",
    // Nextcloud Calendar & Tasks (read-only)
    "nc_calendar_list_calendars",
    "nc_calendar_list_events",
    "nc_calendar_get_event",
    "nc_calendar_get_upcoming_events",
    "nc_calendar_find_availability",
    "nc_calendar_list_todos",
    "nc_calendar_search_todos",
    // Nextcloud WebDAV / Files (read-only)
    "nc_webdav_list_directory",
    "nc_webdav_read_file",
    "nc_webdav_search_files",
    "nc_webdav_find_by_name",
    "nc_webdav_find_by_type",
    "nc_webdav_list_favorites",
    "nc_webdav_list_comments",
    // Nextcloud Sharing (read-only)
    "nc_share_list",
    "nc_share_get",
    // Nextcloud Mail (read-only)
    "nc_mail_list_accounts",
    "nc_mail_list_mailboxes",
    "nc_mail_list_messages",
    "nc_mail_get_message",
    "nc_mail_get_message_source",
    "nc_mail_get_attachment",
    // Nextcloud Contacts (read-only)
    "nc_contacts_list_addressbooks",
    "nc_contacts_list_contacts",
    "nc_contacts_search_contacts",
    // Nextcloud Talk (read-only)
    "talk_list_conversations",
    "talk_get_conversation",
    "talk_get_messages",
    "talk_list_participants",
    "talk_list_reactions",
    // Nextcloud Tables (read-only)
    "nc_tables_list_tables",
    "nc_tables_get_schema",
    "nc_tables_read_table",
    // Nextcloud Deck (read-only)
    "deck_get_boards",
    "deck_get_board",
    "deck_get_board_overview",
    "deck_get_stacks",
    "deck_get_stack",
    "deck_get_cards",
    "deck_get_card",
    "deck_get_archived_stacks",
    "deck_get_labels",
    "deck_get_label",
    "deck_get_card_comments",
    "deck_list_attachments",
    // Nextcloud Collectives (read-only)
    "collectives_get_collectives",
    "collectives_get_pages",
    "collectives_get_page",
    "collectives_search_pages",
    "collectives_get_tags",
    "collectives_get_trashed_pages",
    "collectives_get_trashed_collectives",
    // Nextcloud News (read-only)
    "nc_news_list_folders",
    "nc_news_list_feeds",
    "nc_news_list_items",
    "nc_news_get_item",
    "nc_news_get_starred_items",
    "nc_news_get_unread_items",
    "nc_news_get_feed_health",
    "nc_news_get_status",
    // Nextcloud Cookbook (read-only)
    "nc_cookbook_list_recipes",
    "nc_cookbook_get_recipe",
    "nc_cookbook_search_recipes",
    "nc_cookbook_list_categories",
    "nc_cookbook_get_recipes_in_category",
    "nc_cookbook_list_keywords",
    "nc_cookbook_get_recipes_with_keywords",
];

/// True only when `name` is explicitly listed in [`PARALLEL_SAFE_TOOLS`].
///
/// Unknown, mutating, and side-effecting tool names return `false` (default sequential).
#[must_use]
pub fn is_parallel_safe_tool(name: &str) -> bool {
    PARALLEL_SAFE_TOOLS.contains(&name)
}

/// Returns the per-provider concurrency key for rate-limited external web search/fetch tools.
///
/// Calls sharing a rate-limited provider key are capped at concurrency 1 to prevent parallel HTTP
/// 429 bursts against the same external search/fetch provider while preserving cross-provider
/// parallelism (for example web search alongside project/Drive/Wikipedia reads).
#[must_use]
pub fn rate_limited_provider_key(name: &str, routes: &[(String, String)]) -> Option<String> {
    let is_web = matches!(
        name,
        "tavily_search"
            | "tavily_extract"
            | "tavily_research"
            | "tavily_crawl"
            | "tavily_map"
            | "web_search"
            | "web_fetch"
            | "fetch_url"
    );
    if !is_web {
        return None;
    }
    let route = routes
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, s)| s.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("web-search");
    Some(format!("web:{route}"))
}

/// Configuration for concurrent read-only tool call execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParallelConfig {
    /// Maximum number of concurrent read-only calls in flight (`<= 1` forces sequential).
    pub max_concurrency: usize,
    /// Optional per-call timeout enforced once a call acquires its concurrency permits.
    pub call_timeout: Option<Duration>,
}

impl Default for ParallelConfig {
    fn default() -> Self {
        Self {
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
            call_timeout: Some(DEFAULT_CALL_TIMEOUT),
        }
    }
}

/// One execution unit planned from an assistant turn's `tool_calls` array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    /// A single call that must run sequentially in its original position.
    Sequential(usize),
    /// Two or more independent read-only calls that may run concurrently,
    /// with their results committed in original index order.
    Parallel(Vec<usize>),
}

/// Partition `0..count` into ordered sequential and parallel segments.
///
/// `key_for(i)` returns `Some(cache_key)` only when call `i` is eligible for concurrent execution.
/// Consecutive eligible calls with distinct cache keys are grouped into a [`Segment::Parallel`]
/// (when at least 2 calls qualify and `max_concurrency > 1`). Any ineligible call — or a call whose
/// cache key duplicates an earlier call in the active parallel run — flushes the current run and
/// executes as a [`Segment::Sequential`] barrier in its original order.
pub fn plan_segments<F>(count: usize, max_concurrency: usize, mut key_for: F) -> Vec<Segment>
where
    F: FnMut(usize) -> Option<Vec<u16>>,
{
    if max_concurrency <= 1 {
        return (0..count).map(Segment::Sequential).collect();
    }
    let mut out = Vec::with_capacity(count);
    let mut run: Vec<usize> = Vec::new();
    let mut seen_keys: HashSet<Vec<u16>> = HashSet::new();

    let flush = |run: &mut Vec<usize>, seen: &mut HashSet<Vec<u16>>, out: &mut Vec<Segment>| {
        if run.len() >= 2 {
            out.push(Segment::Parallel(std::mem::take(run)));
        } else if let Some(single) = run.pop() {
            out.push(Segment::Sequential(single));
        }
        seen.clear();
    };

    for idx in 0..count {
        if let Some(key) = key_for(idx) {
            if seen_keys.insert(key) {
                run.push(idx);
                continue;
            }
        }
        flush(&mut run, &mut seen_keys, &mut out);
        out.push(Segment::Sequential(idx));
    }
    flush(&mut run, &mut seen_keys, &mut out);
    out
}

/// Outcome of a single call inside a concurrent batch.
#[derive(Debug, Clone, PartialEq)]
pub enum ParallelOutcome {
    /// The tool future completed (successfully or with a tool-level error).
    Completed { ran: Ran, elapsed_ms: f64 },
    /// Only this call exceeded its per-call timeout; siblings were unaffected.
    TimedOut { timeout: Duration, elapsed_ms: f64 },
    /// The run was cancelled before this call started executing.
    Cancelled,
}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "tool call panicked".to_owned()
    }
}

type Running<'a> = Pin<Box<dyn Future<Output = (usize, ParallelOutcome)> + Send + 'a>>;

/// Independent read-only calls running concurrently: bounded by `config.max_concurrency`, one at a
/// time per rate-limited web provider, each with its own timeout (`config.call_timeout`) and with a
/// panic or error kept to that call.
///
/// [`Batch::next`] hands the results out in the order the calls were given, each as soon as it and
/// every call before it have finished. When `host.cancelled()` resolves or `host.left()` turns true,
/// it notifies `host.abort_in_flight_tools` for every exchange key in the batch, drops what is still
/// running and hands out the results that had finished.
pub struct Batch<'a, H: Host> {
    host: &'a H,
    in_flight: FuturesUnordered<Running<'a>>,
    finished: Vec<Option<ParallelOutcome>>,
    next_slot: usize,
    exchange_keys: Vec<String>,
    cancelled: bool,
}

impl<'a, H: Host> Batch<'a, H> {
    #[must_use]
    pub fn new(host: &'a H, runs: Vec<ToolRun>, config: ParallelConfig) -> Self {
        host.batch_planned(&runs);
        let semaphore = Arc::new(Semaphore::new(config.max_concurrency.max(1)));
        let timeout = config.call_timeout;
        let mut finished = Vec::with_capacity(runs.len());
        let mut exchange_keys: Vec<String> = Vec::new();
        let mut provider_sems: HashMap<String, Arc<Semaphore>> = HashMap::new();
        let in_flight = FuturesUnordered::<Running<'a>>::new();
        for (slot, run) in runs.into_iter().enumerate() {
            finished.push(None);
            if !run.exchange_key.is_empty() && !exchange_keys.contains(&run.exchange_key) {
                exchange_keys.push(run.exchange_key.clone());
            }
            let provider_sem = rate_limited_provider_key(&run.name, &run.routes).map(|key| {
                Arc::clone(
                    provider_sems
                        .entry(key)
                        .or_insert_with(|| Arc::new(Semaphore::new(1))),
                )
            });
            let sem = Arc::clone(&semaphore);
            in_flight.push(Box::pin(async move {
                (slot, run_one(host, run, sem, provider_sem, timeout).await)
            }));
        }
        Self {
            host,
            in_flight,
            finished,
            next_slot: 0,
            exchange_keys,
            cancelled: false,
        }
    }

    /// The next result and the position of its call in `runs`; `None` when there is nothing more
    /// to commit.
    pub async fn next(&mut self) -> Option<(usize, ParallelOutcome)> {
        loop {
            if !self.cancelled && self.host.left() {
                self.cancel();
            }
            while let Some(entry) = self.finished.get_mut(self.next_slot) {
                if let Some(outcome) = entry.take() {
                    let slot = self.next_slot;
                    self.next_slot += 1;
                    return Some((slot, outcome));
                }
                if !self.cancelled {
                    break;
                }
                self.next_slot += 1;
            }
            if self.cancelled || self.next_slot >= self.finished.len() {
                return None;
            }
            let host = self.host;
            tokio::select! {
                biased;
                () = host.cancelled() => self.cancel(),
                done = self.in_flight.next() => {
                    let (slot, outcome) = done?;
                    self.keep(slot, outcome);
                }
            }
        }
    }

    /// Whether the run was cancelled: the caller commits what [`Batch::next`] still gives and stops.
    #[must_use]
    pub fn cancelled(&self) -> bool {
        self.cancelled
    }

    fn keep(&mut self, slot: usize, outcome: ParallelOutcome) {
        if outcome != ParallelOutcome::Cancelled {
            if let Some(entry) = self.finished.get_mut(slot) {
                *entry = Some(outcome);
            }
        }
    }

    fn cancel(&mut self) {
        self.cancelled = true;
        // Keep every call that has already answered, before anything is aborted.
        while let Some(Some((slot, outcome))) = self.in_flight.next().now_or_never() {
            self.keep(slot, outcome);
        }
        if !self.in_flight.is_empty() {
            for key in &self.exchange_keys {
                self.host.abort_in_flight_tools(key);
            }
            self.in_flight = FuturesUnordered::new();
        }
    }
}

async fn run_one<H: Host>(
    host: &H,
    run: ToolRun,
    sem: Arc<Semaphore>,
    provider_sem: Option<Arc<Semaphore>>,
    timeout: Option<Duration>,
) -> ParallelOutcome {
    // Acquire per-provider permit before the global batch permit so queued same-provider
    // calls never hold global concurrency slots idle (strict lock order avoids deadlocks).
    let _provider_permit = match provider_sem {
        Some(psem) => match psem.acquire_owned().await {
            Ok(permit) => Some(permit),
            Err(_) => return ParallelOutcome::Cancelled,
        },
        None => None,
    };
    let Ok(_permit) = sem.acquire_owned().await else {
        return ParallelOutcome::Cancelled;
    };
    if host.left() {
        return ParallelOutcome::Cancelled;
    }
    let started = host.now_ms();
    let call_fut = AssertUnwindSafe(host.execute_tool(&run)).catch_unwind();
    let ran = match (timeout, tokio::runtime::Handle::try_current().is_ok()) {
        (Some(dur), true) => match tokio::time::timeout(dur, call_fut).await {
            Ok(ran) => ran,
            Err(_) => {
                return ParallelOutcome::TimedOut {
                    timeout: dur,
                    elapsed_ms: host.now_ms() - started,
                }
            }
        },
        _ => call_fut.await,
    };
    ParallelOutcome::Completed {
        ran: ran.unwrap_or_else(|payload| {
            Ran::Threw(format!("internal error: {}", panic_message(payload)))
        }),
        elapsed_ms: host.now_ms() - started,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_defaults_unknown_and_mutating_tools_to_sequential() {
        assert!(is_parallel_safe_tool("drive_read_file"));
        assert!(is_parallel_safe_tool("project_search"));
        assert!(is_parallel_safe_tool("web_search"));
        assert!(is_parallel_safe_tool("wikipedia_search"));
        assert!(is_parallel_safe_tool("get_current_time"));
        assert!(is_parallel_safe_tool("nc_webdav_read_file"));

        // Mutating tools must never be in the allowlist.
        assert!(!is_parallel_safe_tool("drive_create_file"));
        assert!(!is_parallel_safe_tool("drive_update_file"));
        assert!(!is_parallel_safe_tool("drive_trash_file"));
        assert!(!is_parallel_safe_tool("project_create_file"));
        assert!(!is_parallel_safe_tool("project_append_file"));
        assert!(!is_parallel_safe_tool("project_replace_text"));
        assert!(!is_parallel_safe_tool("nc_mail_send_message"));
        assert!(!is_parallel_safe_tool("schedule_create"));
        assert!(!is_parallel_safe_tool("space_page_save"));
        assert!(!is_parallel_safe_tool("more_tools"));

        // Unknown / arbitrary custom MCP tools default to sequential.
        assert!(!is_parallel_safe_tool("custom_unknown_tool"));
        assert!(!is_parallel_safe_tool("qa_lookup"));
        assert!(!is_parallel_safe_tool(""));
    }

    #[test]
    fn planner_groups_independent_reads_and_respects_barriers_and_duplicates() {
        // [read0, read1, write2, read3, read4, read4_dup, read5]
        let keys: Vec<Option<Vec<u16>>> = vec![
            Some(vec![1]),
            Some(vec![2]),
            None,
            Some(vec![3]),
            Some(vec![4]),
            Some(vec![4]),
            Some(vec![5]),
        ];
        let segs = plan_segments(keys.len(), 4, |i| keys.get(i).cloned().flatten());
        assert_eq!(
            segs,
            vec![
                Segment::Parallel(vec![0, 1]),
                Segment::Sequential(2),
                Segment::Parallel(vec![3, 4]),
                Segment::Sequential(5),
                Segment::Sequential(6),
            ]
        );
    }

    #[test]
    fn planner_forces_all_sequential_when_max_concurrency_is_one() {
        let segs = plan_segments(4, 1, |i| Some(vec![i as u16]));
        assert_eq!(
            segs,
            vec![
                Segment::Sequential(0),
                Segment::Sequential(1),
                Segment::Sequential(2),
                Segment::Sequential(3),
            ]
        );
    }

    #[test]
    fn rate_limited_provider_key_scopes_web_tools_only() {
        let routes = vec![
            ("tavily_search".to_owned(), "tavily".to_owned()),
            ("tavily_extract".to_owned(), "tavily".to_owned()),
            ("drive_read_file".to_owned(), "gdrive".to_owned()),
        ];
        assert_eq!(
            rate_limited_provider_key("tavily_search", &routes).as_deref(),
            Some("web:tavily")
        );
        assert_eq!(
            rate_limited_provider_key("tavily_extract", &routes).as_deref(),
            Some("web:tavily")
        );
        assert_eq!(
            rate_limited_provider_key("web_search", &routes).as_deref(),
            Some("web:web-search")
        );
        assert_eq!(rate_limited_provider_key("drive_read_file", &routes), None);
        assert_eq!(
            rate_limited_provider_key("project_read_file", &routes),
            None
        );
    }
}

//! Durable, rotated, zero-PII per-turn capacity metrics log (`sbstndalton/noevia#3226`).
//!
//! Writes one compact JSONL line per turn to `<data_dir>/turn-metrics.jsonl`, rotated across at
//! most [`MAX_FILES`] files (`turn-metrics.jsonl`, `.1` .. `.4`) of at most [`MAX_FILE_BYTES`]
//! each (bounded at 25 MiB total on disk). All files are created `0600` with `O_NOFOLLOW |
//! O_NONBLOCK` and checked to be regular files.
//!
//! Strict privacy contract: ONLY non-sensitive operational fields are persisted:
//! - `ts`: epoch milliseconds at turn start
//! - `lane`: static enum (`chat`, `cowork`, `agent`, `code`)
//! - `model`: sanitized model id only (`[A-Za-z0-9._:/+-]`, max 128 bytes), else `null`
//! - `promptBucket`: static coarse bucket (`<2k`, `2k-8k`, `8k-32k`, `32k-128k`, `128k+`)
//! - `ttftMs`: monotonic time to first text token in ms, or `null` if none arrived
//! - `durationMs`: monotonic total turn duration in ms
//! - `concurrency`: in-flight turn count at turn start (including this turn)
//! - `outcome`: static enum (`ok`, `error`, `cancelled`, `timeout`)
//!
//! Never records prompt text, response text, raw prompt sizes/token counts, user/account IDs,
//! chat IDs, project names, secrets, or Diary data.
//!
//! Non-blocking and fail-open: hot-path writes use a bounded `try_send` channel to a single
//! background writer thread. Queue overflow, filesystem errors, permission errors, or symlink
//! refusals never block or fail a chat turn; failures emit at most one content-free warning per
//! minute to stderr.

use axum::http::StatusCode;
use js_json::{wtf16, JValue};
use serde::{Deserialize, Serialize};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Active JSONL log filename under `data_dir`.
pub const FILE_NAME: &str = "turn-metrics.jsonl";
/// Maximum size per log file (5 MiB).
pub const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// Maximum number of log files kept including the active file (`5 * 5 MiB = 25 MiB`).
pub const MAX_FILES: usize = 5;
/// Bounded in-memory queue capacity between request threads and the writer thread.
pub const QUEUE_CAPACITY: usize = 1024;

const MAX_MODEL_LEN: usize = 128;
const MAX_META_LINE_BYTES: usize = 16 * 1024;
const MAX_ERROR_LINE_BYTES: usize = 4 * 1024;
const WARN_EVERY_MS: i64 = 60_000;

/// Coarse non-PII turn lane label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnLane {
    Chat,
    Cowork,
    Agent,
    Code,
}

/// Bucketed prompt size so exact user prompt lengths and token counts are never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptBucket {
    #[serde(rename = "<2k")]
    Under2k,
    #[serde(rename = "2k-8k")]
    From2kTo8k,
    #[serde(rename = "8k-32k")]
    From8kTo32k,
    #[serde(rename = "32k-128k")]
    From32kTo128k,
    #[serde(rename = "128k+")]
    Over128k,
}

impl PromptBucket {
    /// Buckets an estimated or reported prompt token count.
    #[must_use]
    pub const fn from_tokens(tokens: u64) -> Self {
        if tokens < 2_000 {
            Self::Under2k
        } else if tokens < 8_000 {
            Self::From2kTo8k
        } else if tokens < 32_000 {
            Self::From8kTo32k
        } else if tokens < 128_000 {
            Self::From32kTo128k
        } else {
            Self::Over128k
        }
    }

    /// Buckets a JSON `promptTokens` number, discarding invalid/negative/non-finite values.
    #[must_use]
    pub fn from_prompt_tokens_f64(tokens: f64) -> Option<Self> {
        if !tokens.is_finite() || tokens < 0.0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let clamped = if tokens >= u64::MAX as f64 {
            u64::MAX
        } else {
            tokens.floor() as u64
        };
        Some(Self::from_tokens(clamped))
    }

    /// Rough fallback estimate from raw request body byte length (~4 bytes per token).
    #[must_use]
    pub const fn from_request_bytes(bytes: usize) -> Self {
        Self::from_tokens((bytes / 4) as u64)
    }
}

/// Static terminal outcome enum for a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnOutcome {
    Ok,
    Error,
    Cancelled,
    Timeout,
}

impl TurnOutcome {
    /// Maps a non-streaming HTTP status to a static turn outcome.
    #[must_use]
    pub fn from_status(status: StatusCode) -> Self {
        if status.is_success() {
            Self::Ok
        } else if status == StatusCode::REQUEST_TIMEOUT || status == StatusCode::GATEWAY_TIMEOUT {
            Self::Timeout
        } else {
            Self::Error
        }
    }
}

/// One durable JSONL record containing only non-sensitive operational metrics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnRecord {
    pub ts: i64,
    pub lane: TurnLane,
    pub model: Option<String>,
    pub prompt_bucket: PromptBucket,
    pub ttft_ms: Option<u64>,
    pub duration_ms: u64,
    pub concurrency: u32,
    pub outcome: TurnOutcome,
}

/// Strictly validates a model identifier so prompt text, emails, URLs, or control characters can
/// never enter the durable log.
#[must_use]
pub fn sanitize_model(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.len() > MAX_MODEL_LEN
        || raw.contains("://")
        || raw.starts_with('/')
        || raw.split('/').any(|seg| seg == "..")
    {
        return None;
    }
    let allowed = raw
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':' | b'/' | b'+'));
    allowed.then(|| raw.to_owned())
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn duration_ms(elapsed: Duration) -> u64 {
    u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
}

fn is_timeout_code(s: &str) -> bool {
    matches!(
        s,
        "timeout" | "timed_out" | "request_timeout" | "gateway_timeout" | "upstream_timeout"
    )
}

enum Msg {
    Record(TurnRecord),
    Flush(mpsc::SyncSender<()>),
}

/// Process-wide handle to the durable rotated turn-metrics logger.
pub struct TurnLog {
    tx: Option<mpsc::SyncSender<Msg>>,
    in_flight: Arc<AtomicUsize>,
    dropped: Arc<AtomicU64>,
}

impl TurnLog {
    /// Creates a logger writing to `<dir>/turn-metrics.jsonl` with default 5 MiB x 5 rotation.
    /// When `dir` is `None`, records are discarded while concurrency is still tracked.
    #[must_use]
    pub fn new(dir: Option<PathBuf>) -> Arc<Self> {
        Self::with_limits(dir, MAX_FILE_BYTES, MAX_FILES, QUEUE_CAPACITY)
    }

    /// Creates a logger with explicit rotation and queue limits (used by tests).
    #[must_use]
    pub fn with_limits(
        dir: Option<PathBuf>,
        max_file_bytes: u64,
        max_files: usize,
        queue_capacity: usize,
    ) -> Arc<Self> {
        let max_files = max_files.max(1);
        let queue_capacity = queue_capacity.max(1);
        let tx = dir.and_then(|path| {
            let (tx, rx) = mpsc::sync_channel::<Msg>(queue_capacity);
            let mut writer = Writer {
                dir: path,
                max_file_bytes,
                max_files,
                last_warn_ms: None,
            };
            std::thread::Builder::new()
                .name("turn-log-writer".into())
                .spawn(move || {
                    for msg in rx {
                        match msg {
                            Msg::Record(rec) => writer.write_record(&rec),
                            Msg::Flush(ack) => {
                                let _ = ack.send(());
                            }
                        }
                    }
                })
                .ok()
                .map(|_| tx)
        });
        Arc::new(Self {
            tx,
            in_flight: Arc::new(AtomicUsize::new(0)),
            dropped: Arc::new(AtomicU64::new(0)),
        })
    }

    /// Begins tracking one turn, capturing start timestamp and in-flight concurrency.
    #[must_use]
    pub fn start(
        self: &Arc<Self>,
        lane: TurnLane,
        prompt_bucket: PromptBucket,
        model: Option<String>,
    ) -> TurnGuard {
        let active = self
            .in_flight
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        let concurrency = u32::try_from(active).unwrap_or(u32::MAX);
        TurnGuard {
            log: Arc::clone(self),
            ts: now_ms(),
            started: Instant::now(),
            lane,
            model: model.as_deref().and_then(sanitize_model),
            prompt_bucket,
            ttft_ms: None,
            concurrency,
            saw_timeout: false,
            finished: false,
        }
    }

    /// Current number of active (unfinished) turns.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::Relaxed)
    }

    /// Number of records dropped because the bounded writer queue was full.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Non-blocking enqueue. Never blocks or fails a turn.
    fn enqueue(&self, record: TurnRecord) {
        let Some(tx) = self.tx.as_ref() else {
            return;
        };
        if tx.try_send(Msg::Record(record)).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Waits up to `timeout` for all previously enqueued records to be written.
    /// Strictly bounded even when the writer queue is full and the writer thread is stalled.
    pub fn flush_timeout(&self, timeout: Duration) -> bool {
        let Some(tx) = self.tx.as_ref() else {
            return true;
        };
        let deadline = Instant::now() + timeout;
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        let mut msg = Some(Msg::Flush(ack_tx));
        loop {
            let Some(current) = msg.take() else {
                return false;
            };
            match tx.try_send(current) {
                Ok(()) => break,
                Err(mpsc::TrySendError::Disconnected(_)) => return false,
                Err(mpsc::TrySendError::Full(returned)) => {
                    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                        return false;
                    };
                    if remaining.is_zero() {
                        return false;
                    }
                    msg = Some(returned);
                    std::thread::sleep(remaining.min(Duration::from_millis(2)));
                }
            }
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        ack_rx.recv_timeout(remaining).is_ok()
    }
}

/// RAII guard for one turn. Emits a `cancelled` record and releases the concurrency count if
/// dropped before [`TurnGuard::finish`] is called.
pub struct TurnGuard {
    log: Arc<TurnLog>,
    ts: i64,
    started: Instant,
    lane: TurnLane,
    model: Option<String>,
    prompt_bucket: PromptBucket,
    ttft_ms: Option<u64>,
    concurrency: u32,
    saw_timeout: bool,
    finished: bool,
}

impl TurnGuard {
    /// Records time to first token if not already recorded.
    pub fn mark_first_token(&mut self) {
        if self.ttft_ms.is_none() {
            self.ttft_ms = Some(duration_ms(self.started.elapsed()));
        }
    }

    /// Updates the turn's model id if `raw` passes strict sanitization.
    pub fn set_model(&mut self, raw: &str) {
        if let Some(clean) = sanitize_model(raw) {
            self.model = Some(clean);
        }
    }

    /// Updates the prompt bucket from a reported prompt token count (raw count is discarded).
    pub fn set_prompt_tokens_f64(&mut self, tokens: f64) {
        if let Some(bucket) = PromptBucket::from_prompt_tokens_f64(tokens) {
            self.prompt_bucket = bucket;
        }
    }

    /// Whether an upstream error event indicated a timeout.
    #[must_use]
    pub const fn saw_timeout(&self) -> bool {
        self.saw_timeout
    }

    /// Observes only the event type label (used for streamed/overflow lines without parsing).
    pub fn observe_event_type(&mut self, kind: &str) {
        if kind == "delta" || kind == "preamble" {
            self.mark_first_token();
        }
    }

    /// Observes one NDJSON event line for TTFT, authoritative model id, prompt bucket refinement,
    /// and timeout classification. Never inspects or retains prompt/response text or identifiers.
    pub fn observe_ndjson_line(&mut self, line: &[u8]) {
        let Some(kind) = crate::chat_wire::event_type(line) else {
            return;
        };
        match kind {
            "delta" | "preamble" => self.mark_first_token(),
            "meta" | "done" | "telemetry" if line.len() <= MAX_META_LINE_BYTES => {
                if let Ok(text) = std::str::from_utf8(line) {
                    if let Ok(obj) = wtf16::parse(text) {
                        if let Some(model) = obj.get("model").as_str() {
                            self.set_model(model);
                        }
                    }
                }
            }
            "usage" if line.len() <= MAX_META_LINE_BYTES => {
                if let Ok(text) = std::str::from_utf8(line) {
                    if let Ok(obj) = wtf16::parse(text) {
                        if let Some(model) = obj.get("model").as_str() {
                            self.set_model(model);
                        }
                        if let JValue::Num(tokens) = obj.get("promptTokens") {
                            self.set_prompt_tokens_f64(*tokens);
                        }
                    }
                }
            }
            "error" if line.len() <= MAX_ERROR_LINE_BYTES => {
                if let Ok(text) = std::str::from_utf8(line) {
                    if let Ok(obj) = wtf16::parse(text) {
                        if matches!(obj.get("timedOut"), JValue::Bool(true))
                            || obj.get("code").as_str().is_some_and(is_timeout_code)
                            || obj.get("error").as_str().is_some_and(is_timeout_code)
                        {
                            self.saw_timeout = true;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Finalizes the turn with `outcome`, decrements in-flight concurrency, and enqueues the record.
    pub fn finish(mut self, outcome: TurnOutcome) {
        self.emit(outcome);
    }

    fn emit(&mut self, outcome: TurnOutcome) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.log.in_flight.fetch_sub(1, Ordering::Relaxed);
        let record = TurnRecord {
            ts: self.ts,
            lane: self.lane,
            model: self.model.take(),
            prompt_bucket: self.prompt_bucket,
            ttft_ms: self.ttft_ms,
            duration_ms: duration_ms(self.started.elapsed()),
            concurrency: self.concurrency,
            outcome,
        };
        self.log.enqueue(record);
    }
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        self.emit(TurnOutcome::Cancelled);
    }
}

struct Writer {
    dir: PathBuf,
    max_file_bytes: u64,
    max_files: usize,
    last_warn_ms: Option<i64>,
}

impl Writer {
    fn warn_rate_limited(&mut self) {
        let now = now_ms();
        if self
            .last_warn_ms
            .is_none_or(|at| now.saturating_sub(at) >= WARN_EVERY_MS)
        {
            self.last_warn_ms = Some(now);
            eprintln!("noevia-server: turn metrics log could not be written");
        }
    }

    fn write_record(&mut self, record: &TurnRecord) {
        if self.try_write_record(record).is_err() {
            self.warn_rate_limited();
        }
    }

    fn try_write_record(&self, record: &TurnRecord) -> Result<(), ()> {
        let mut line = serde_json::to_vec(record).map_err(|_| ())?;
        if line.contains(&b'\n') || line.contains(&b'\r') {
            return Err(());
        }
        line.push(b'\n');
        let line_len = u64::try_from(line.len()).map_err(|_| ())?;
        if line_len > self.max_file_bytes {
            return Err(());
        }

        let dirfd = open_dir_nofollow(&self.dir)?;
        let mut file = open_active_0600(&dirfd)?;
        let active_len = verify_and_tighten_0600(&file)?;

        if active_len > 0 && active_len.saturating_add(line_len) > self.max_file_bytes {
            // Active file is already verified regular and tightened to exact 0600 before rotation.
            drop(file);
            self.rotate(&dirfd)?;
            file = open_active_0600(&dirfd)?;
            let post_len = verify_and_tighten_0600(&file)?;
            if post_len.saturating_add(line_len) > self.max_file_bytes {
                return Err(());
            }
        }

        file.write_all(&line).map_err(|_| ())?;
        file.flush().map_err(|_| ())?;
        Ok(())
    }

    fn rotated_name(index: usize) -> String {
        format!("{FILE_NAME}.{index}")
    }

    fn rotate(&self, dirfd: &rustix::fd::OwnedFd) -> Result<(), ()> {
        use rustix::fs::{renameat, unlinkat, AtFlags};
        use rustix::io::Errno;

        verify_regular_or_missing(dirfd, FILE_NAME)?;
        if self.max_files <= 1 {
            return match unlinkat(dirfd, FILE_NAME, AtFlags::empty()) {
                Ok(()) | Err(Errno::NOENT) => Ok(()),
                Err(_) => Err(()),
            };
        }

        for i in 1..self.max_files {
            verify_regular_or_missing(dirfd, &Self::rotated_name(i))?;
        }

        let oldest = Self::rotated_name(self.max_files - 1);
        match unlinkat(dirfd, oldest.as_str(), AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => {}
            Err(_) => return Err(()),
        }
        for i in (1..self.max_files - 1).rev() {
            let from = Self::rotated_name(i);
            let to = Self::rotated_name(i + 1);
            match renameat(dirfd, from.as_str(), dirfd, to.as_str()) {
                Ok(()) | Err(Errno::NOENT) => {}
                Err(_) => return Err(()),
            }
        }
        let first = Self::rotated_name(1);
        match renameat(dirfd, FILE_NAME, dirfd, first.as_str()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(_) => Err(()),
        }
    }
}

fn open_dir_nofollow(dir: &Path) -> Result<rustix::fd::OwnedFd, ()> {
    use rustix::fs::{open, Mode, OFlags};
    open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| ())
}

fn open_active_0600(dirfd: &rustix::fd::OwnedFd) -> Result<std::fs::File, ()> {
    use rustix::fs::{openat, Mode, OFlags};
    let fd = openat(
        dirfd,
        FILE_NAME,
        OFlags::WRONLY
            | OFlags::CREATE
            | OFlags::APPEND
            | OFlags::NOFOLLOW
            | OFlags::NONBLOCK
            | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o600),
    )
    .map_err(|_| ())?;
    Ok(std::fs::File::from(fd))
}

fn verify_and_tighten_0600(file: &std::fs::File) -> Result<u64, ()> {
    use rustix::fs::{fchmod, fstat, FileType, Mode};
    let st = fstat(file).map_err(|_| ())?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(());
    }
    if (st.st_mode & 0o7777) != 0o600 {
        // Fail closed if permissions cannot be tightened to strict 0600.
        fchmod(file, Mode::from_raw_mode(0o600)).map_err(|_| ())?;
    }
    u64::try_from(st.st_size).map_err(|_| ())
}

fn verify_regular_or_missing(dirfd: &rustix::fd::OwnedFd, name: &str) -> Result<(), ()> {
    use rustix::fs::{statat, AtFlags, FileType};
    match statat(dirfd, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) if FileType::from_raw_mode(st.st_mode) == FileType::RegularFile => Ok(()),
        Ok(_) => Err(()),
        Err(rustix::io::Errno::NOENT) => Ok(()),
        Err(_) => Err(()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn read_records(path: &Path) -> Vec<TurnRecord> {
        let text = std::fs::read_to_string(path).unwrap();
        text.lines()
            .map(|l| serde_json::from_str::<TurnRecord>(l).unwrap())
            .collect()
    }

    #[test]
    fn prompt_buckets_cover_all_boundaries_without_raw_counts() {
        assert_eq!(PromptBucket::from_tokens(0), PromptBucket::Under2k);
        assert_eq!(PromptBucket::from_tokens(1_999), PromptBucket::Under2k);
        assert_eq!(PromptBucket::from_tokens(2_000), PromptBucket::From2kTo8k);
        assert_eq!(PromptBucket::from_tokens(7_999), PromptBucket::From2kTo8k);
        assert_eq!(PromptBucket::from_tokens(8_000), PromptBucket::From8kTo32k);
        assert_eq!(PromptBucket::from_tokens(31_999), PromptBucket::From8kTo32k);
        assert_eq!(
            PromptBucket::from_tokens(32_000),
            PromptBucket::From32kTo128k
        );
        assert_eq!(
            PromptBucket::from_tokens(127_999),
            PromptBucket::From32kTo128k
        );
        assert_eq!(PromptBucket::from_tokens(128_000), PromptBucket::Over128k);
        assert_eq!(PromptBucket::from_tokens(500_000), PromptBucket::Over128k);

        assert_eq!(
            PromptBucket::from_request_bytes(4_000),
            PromptBucket::Under2k
        );
        assert_eq!(
            PromptBucket::from_request_bytes(8_000),
            PromptBucket::From2kTo8k
        );
        assert_eq!(PromptBucket::from_prompt_tokens_f64(-1.0), None);
        assert_eq!(PromptBucket::from_prompt_tokens_f64(f64::NAN), None);
        assert_eq!(PromptBucket::from_prompt_tokens_f64(f64::INFINITY), None);
        assert_eq!(
            PromptBucket::from_prompt_tokens_f64(12_345.0),
            Some(PromptBucket::From8kTo32k)
        );
    }

    #[test]
    fn sanitize_model_rejects_pii_and_control_chars() {
        assert_eq!(
            sanitize_model("org/qwen3-32b:Q4_K_M+ctx").as_deref(),
            Some("org/qwen3-32b:Q4_K_M+ctx")
        );
        assert_eq!(sanitize_model(""), None);
        assert_eq!(sanitize_model("hello world prompt"), None);
        assert_eq!(sanitize_model("user@example.com"), None);
        assert_eq!(sanitize_model("model\n{\"evil\":1}"), None);
        assert_eq!(sanitize_model("model?token=secret"), None);
        assert_eq!(sanitize_model("https://example.com/secret"), None);
        assert_eq!(sanitize_model("http://internal.host/m"), None);
        assert_eq!(sanitize_model("file:///etc/passwd"), None);
        assert_eq!(sanitize_model("/absolute/path/model"), None);
        assert_eq!(sanitize_model("org/../secret"), None);
        assert_eq!(sanitize_model(&"a".repeat(MAX_MODEL_LEN + 1)), None);
    }

    #[test]
    fn records_survive_restart_and_append_cleanly() {
        let dir = tempfile::tempdir().unwrap();

        let log1 = TurnLog::with_limits(
            Some(dir.path().to_path_buf()),
            MAX_FILE_BYTES,
            MAX_FILES,
            32,
        );
        let mut g1 = log1.start(
            TurnLane::Chat,
            PromptBucket::Under2k,
            Some("model-a".to_owned()),
        );
        g1.mark_first_token();
        g1.finish(TurnOutcome::Ok);
        assert!(log1.flush_timeout(Duration::from_secs(2)));
        drop(log1);

        // Simulated restart: fresh TurnLog on the same durable directory.
        let log2 = TurnLog::with_limits(
            Some(dir.path().to_path_buf()),
            MAX_FILE_BYTES,
            MAX_FILES,
            32,
        );
        let g2 = log2.start(
            TurnLane::Cowork,
            PromptBucket::From8kTo32k,
            Some("model-b".to_owned()),
        );
        g2.finish(TurnOutcome::Error);
        assert!(log2.flush_timeout(Duration::from_secs(2)));

        let records = read_records(&dir.path().join(FILE_NAME));
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].lane, TurnLane::Chat);
        assert_eq!(records[0].model.as_deref(), Some("model-a"));
        assert_eq!(records[0].prompt_bucket, PromptBucket::Under2k);
        assert!(records[0].ttft_ms.is_some());
        assert_eq!(records[0].outcome, TurnOutcome::Ok);

        assert_eq!(records[1].lane, TurnLane::Cowork);
        assert_eq!(records[1].model.as_deref(), Some("model-b"));
        assert_eq!(records[1].prompt_bucket, PromptBucket::From8kTo32k);
        assert_eq!(records[1].ttft_ms, None);
        assert_eq!(records[1].outcome, TurnOutcome::Error);
    }

    #[test]
    fn concurrency_ttft_duration_and_outcomes_are_recorded_accurately() {
        let dir = tempfile::tempdir().unwrap();
        let log = TurnLog::with_limits(
            Some(dir.path().to_path_buf()),
            MAX_FILE_BYTES,
            MAX_FILES,
            32,
        );

        let mut g1 = log.start(TurnLane::Chat, PromptBucket::Under2k, None);
        let g2 = log.start(
            TurnLane::Chat,
            PromptBucket::From2kTo8k,
            Some("m2".to_owned()),
        );
        let mut g3 = log.start(
            TurnLane::Agent,
            PromptBucket::Over128k,
            Some("m3".to_owned()),
        );
        assert_eq!(log.in_flight(), 3);

        std::thread::sleep(Duration::from_millis(15));
        g1.observe_ndjson_line(
            br#"{"type":"meta","model":"backend-model","chatId":"secret-chat-id"}"#,
        );
        g1.observe_ndjson_line(br#"{"type":"delta","text":"TOP-SECRET-PROMPT-REPLY"}"#);
        let first_ttft = g1.ttft_ms.unwrap();
        std::thread::sleep(Duration::from_millis(15));
        // Second token must not overwrite TTFT.
        g1.observe_ndjson_line(br#"{"type":"delta","text":"more"}"#);
        assert_eq!(g1.ttft_ms, Some(first_ttft));
        g1.observe_ndjson_line(br#"{"type":"usage","promptTokens":12345,"userId":"secret-user"}"#);
        g1.finish(TurnOutcome::Ok);

        // Drop g2 without finishing => cancelled, ttft null.
        drop(g2);

        // g3 sees timeout error event.
        g3.observe_ndjson_line(br#"{"type":"error","code":"upstream_timeout"}"#);
        assert!(g3.saw_timeout());
        g3.finish(TurnOutcome::Timeout);

        assert_eq!(log.in_flight(), 0);
        assert!(log.flush_timeout(Duration::from_secs(2)));

        let raw = std::fs::read_to_string(dir.path().join(FILE_NAME)).unwrap();
        // Zero content / zero PII / zero exact prompt count leakage.
        for forbidden in [
            "TOP-SECRET-PROMPT-REPLY",
            "secret-chat-id",
            "secret-user",
            "12345",
        ] {
            assert!(!raw.contains(forbidden), "leaked {forbidden} into {raw}");
        }

        let recs = read_records(&dir.path().join(FILE_NAME));
        assert_eq!(recs.len(), 3);
        assert_eq!(recs[0].concurrency, 1);
        assert_eq!(recs[0].model.as_deref(), Some("backend-model"));
        assert_eq!(recs[0].prompt_bucket, PromptBucket::From8kTo32k);
        assert!(recs[0].ttft_ms.unwrap() >= 10);
        assert!(recs[0].duration_ms >= recs[0].ttft_ms.unwrap());
        assert_eq!(recs[0].outcome, TurnOutcome::Ok);

        assert_eq!(recs[1].concurrency, 2);
        assert_eq!(recs[1].ttft_ms, None);
        assert_eq!(recs[1].outcome, TurnOutcome::Cancelled);

        assert_eq!(recs[2].concurrency, 3);
        assert_eq!(recs[2].lane, TurnLane::Agent);
        assert_eq!(recs[2].outcome, TurnOutcome::Timeout);
        assert_eq!(recs[2].ttft_ms, None);
    }

    #[test]
    fn rotation_caps_file_size_file_count_and_enforces_0600_perms() {
        let dir = tempfile::tempdir().unwrap();
        let max_file_bytes = 512u64;
        let max_files = 5usize;
        let log = TurnLog::with_limits(
            Some(dir.path().to_path_buf()),
            max_file_bytes,
            max_files,
            128,
        );

        for i in 0..40 {
            let g = log.start(
                TurnLane::Chat,
                PromptBucket::From2kTo8k,
                Some(format!("model-{i:03}")),
            );
            g.finish(TurnOutcome::Ok);
        }
        assert!(log.flush_timeout(Duration::from_secs(2)));

        let entries: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap())
            .collect();
        assert!(
            entries.len() <= max_files,
            "expected <= {max_files} files, got {}",
            entries.len()
        );
        let mut total_bytes = 0u64;
        for entry in &entries {
            let meta = entry.metadata().unwrap();
            assert!(
                meta.len() <= max_file_bytes,
                "file exceeded cap: {}",
                meta.len()
            );
            total_bytes += meta.len();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                assert_eq!(
                    meta.permissions().mode() & 0o777,
                    0o600,
                    "expected 0600 on {:?}",
                    entry.path()
                );
            }
        }
        assert!(total_bytes <= max_file_bytes * max_files as u64);

        // Newest record lives in active file, oldest rotated away.
        let active = read_records(&dir.path().join(FILE_NAME));
        assert_eq!(active.last().unwrap().model.as_deref(), Some("model-039"));
        assert!(!dir.path().join(format!("{FILE_NAME}.{max_files}")).exists());
    }

    #[test]
    fn write_and_permission_errors_fail_open() {
        // 1. Path is a regular file, not a directory.
        let tmp = tempfile::tempdir().unwrap();
        let not_a_dir = tmp.path().join("file");
        std::fs::write(&not_a_dir, b"x").unwrap();
        let log = TurnLog::with_limits(Some(not_a_dir), MAX_FILE_BYTES, MAX_FILES, 8);
        log.start(TurnLane::Chat, PromptBucket::Under2k, None)
            .finish(TurnOutcome::Ok);
        assert!(log.flush_timeout(Duration::from_secs(2)));

        // 2. Symlink at active log path is refused and target is untouched.
        let sym_dir = tempfile::tempdir().unwrap();
        let canary = sym_dir.path().join("canary");
        std::fs::write(&canary, b"keep-me").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&canary, sym_dir.path().join(FILE_NAME)).unwrap();
        let log_sym = TurnLog::with_limits(
            Some(sym_dir.path().to_path_buf()),
            MAX_FILE_BYTES,
            MAX_FILES,
            8,
        );
        log_sym
            .start(TurnLane::Chat, PromptBucket::Under2k, None)
            .finish(TurnOutcome::Ok);
        assert!(log_sym.flush_timeout(Duration::from_secs(2)));
        assert_eq!(std::fs::read_to_string(&canary).unwrap(), "keep-me");

        // 3. Record larger than max_file_bytes is dropped without exceeding cap.
        let tiny_dir = tempfile::tempdir().unwrap();
        let log_tiny = TurnLog::with_limits(Some(tiny_dir.path().to_path_buf()), 16, 5, 8);
        log_tiny
            .start(TurnLane::Chat, PromptBucket::Under2k, Some("m".to_owned()))
            .finish(TurnOutcome::Ok);
        assert!(log_tiny.flush_timeout(Duration::from_secs(2)));
        assert!(!tiny_dir.path().join(FILE_NAME).exists());

        // 4. data_dir = None is a safe no-op that still tracks concurrency.
        let log_none = TurnLog::new(None);
        let g = log_none.start(TurnLane::Chat, PromptBucket::Under2k, None);
        assert_eq!(log_none.in_flight(), 1);
        g.finish(TurnOutcome::Ok);
        assert_eq!(log_none.in_flight(), 0);
        assert!(log_none.flush_timeout(Duration::from_secs(1)));

        // 5. Read-only directory fails open (skipped only if running as root).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let ro_dir = tempfile::tempdir().unwrap();
            std::fs::set_permissions(ro_dir.path(), std::fs::Permissions::from_mode(0o500))
                .unwrap();
            let log_ro = TurnLog::with_limits(
                Some(ro_dir.path().to_path_buf()),
                MAX_FILE_BYTES,
                MAX_FILES,
                8,
            );
            log_ro
                .start(TurnLane::Chat, PromptBucket::Under2k, None)
                .finish(TurnOutcome::Error);
            assert!(log_ro.flush_timeout(Duration::from_secs(2)));
            std::fs::set_permissions(ro_dir.path(), std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
    }

    #[test]
    fn queue_overflow_drops_non_blocking() {
        let (tx, _rx) = mpsc::sync_channel(1);
        let log = Arc::new(TurnLog {
            tx: Some(tx),
            in_flight: Arc::new(AtomicUsize::new(0)),
            dropped: Arc::new(AtomicU64::new(0)),
        });
        log.start(TurnLane::Chat, PromptBucket::Under2k, None)
            .finish(TurnOutcome::Ok);
        log.start(TurnLane::Chat, PromptBucket::Under2k, None)
            .finish(TurnOutcome::Ok);
        assert_eq!(log.dropped(), 1);
        assert_eq!(log.in_flight(), 0);
    }

    #[test]
    fn existing_loose_permissions_are_tightened_to_0600_on_append() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(FILE_NAME);
            std::fs::write(&path, b"").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

            let log =
                TurnLog::with_limits(Some(dir.path().to_path_buf()), MAX_FILE_BYTES, MAX_FILES, 8);
            log.start(TurnLane::Chat, PromptBucket::Under2k, Some("m".to_owned()))
                .finish(TurnOutcome::Ok);
            assert!(log.flush_timeout(Duration::from_secs(2)));

            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn flush_timeout_returns_false_promptly_when_queue_is_full() {
        let (tx, _rx) = mpsc::sync_channel(1);
        let log = Arc::new(TurnLog {
            tx: Some(tx),
            in_flight: Arc::new(AtomicUsize::new(0)),
            dropped: Arc::new(AtomicU64::new(0)),
        });
        log.start(TurnLane::Chat, PromptBucket::Under2k, None)
            .finish(TurnOutcome::Ok);

        let started = Instant::now();
        let flushed = log.flush_timeout(Duration::from_millis(50));
        assert!(
            !flushed,
            "flush_timeout must report false when queue stays full"
        );
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "flush_timeout blocked too long: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn loose_mode_active_file_is_tightened_to_0600_before_rotation() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let dir = tempfile::tempdir().unwrap();
            let active = dir.path().join(FILE_NAME);
            // Seed with a loose 0o750 file larger than cap so the very next write rotates it.
            std::fs::write(&active, vec![b'x'; 256]).unwrap();
            std::fs::set_permissions(&active, std::fs::Permissions::from_mode(0o750)).unwrap();

            let log = TurnLog::with_limits(Some(dir.path().to_path_buf()), 256, 5, 8);
            log.start(TurnLane::Chat, PromptBucket::Under2k, Some("m".to_owned()))
                .finish(TurnOutcome::Ok);
            assert!(log.flush_timeout(Duration::from_secs(2)));

            let rotated = dir.path().join(format!("{FILE_NAME}.1"));
            assert!(rotated.exists(), "expected active file to rotate to .1");
            assert_eq!(
                std::fs::metadata(&rotated).unwrap().permissions().mode() & 0o7777,
                0o600,
                "rotated file must be tightened to exact 0600 before rename"
            );
            assert_eq!(
                std::fs::metadata(&active).unwrap().permissions().mode() & 0o7777,
                0o600,
                "new active file must be exact 0600"
            );
        }
    }

    #[test]
    fn symlink_at_rotated_slot_blocks_rotation_without_touching_canary() {
        #[cfg(unix)]
        {
            let dir = tempfile::tempdir().unwrap();
            let active = dir.path().join(FILE_NAME);
            let canary = dir.path().join("canary");
            std::fs::write(&active, vec![b'a'; 256]).unwrap();
            std::fs::write(&canary, b"keep-me").unwrap();
            std::os::unix::fs::symlink(&canary, dir.path().join(format!("{FILE_NAME}.1"))).unwrap();

            let log = TurnLog::with_limits(Some(dir.path().to_path_buf()), 256, 5, 8);
            log.start(TurnLane::Chat, PromptBucket::Under2k, Some("m".to_owned()))
                .finish(TurnOutcome::Ok);
            assert!(log.flush_timeout(Duration::from_secs(2)));

            assert_eq!(std::fs::read_to_string(&canary).unwrap(), "keep-me");
            assert!(
                !dir.path().join(format!("{FILE_NAME}.2")).exists(),
                "symlink at .1 must not be rotated into .2"
            );
            assert_eq!(
                std::fs::metadata(&active).unwrap().len(),
                256,
                "active file must not exceed cap when rotation is refused"
            );
        }
    }

    #[test]
    #[allow(clippy::panic)]
    fn panic_unwind_releases_in_flight_concurrency() {
        let log = TurnLog::new(None);
        let guard = log.start(TurnLane::Chat, PromptBucket::Under2k, None);
        assert_eq!(log.in_flight(), 1);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _held = guard;
            panic!("synthetic unwind");
        }));
        assert!(res.is_err());
        assert_eq!(log.in_flight(), 0);
    }
}

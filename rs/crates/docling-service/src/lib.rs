#![forbid(unsafe_code)]
//! Bounded Docling engine transport. HTTP ownership lives in this crate, not Python.

/// The image health probe (the HEALTHCHECK's python urllib one-liner in Rust).
pub mod health;
/// Synthetic PDFs for the extraction tests (services docling/synthetic_pdfs.py in Rust).
pub mod synthetic;
use serde_json::{json, Value};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::{timeout_at, Instant},
};

pub const BODY_CAP: usize = 25 * 1024 * 1024;
/// sbstndalton/noevia#1867: a request for a page range of a PDF (`X-Document-Pages: first-last`) may
/// carry a file up to `Config::ranged_body_cap` (DOCLING_RANGED_MAX_BYTES, default 96 MiB): only the
/// range is converted, and the body is streamed to the temp file in CHUNK pieces, never held whole.
pub const RANGED_BODY_CAP: usize = 96 * 1024 * 1024;
pub const MAX_RANGE_PAGES: u64 = 200;
const CHUNK: usize = 1024 * 1024;
/// The body has `body_timeout` per read and, in all, `body_timeout` plus one second per BODY_RATE bytes.
const BODY_RATE: usize = 256 * 1024;
pub const CONNECTION_CAP: usize = 8;
// Two million Unicode characters can require 24 MB as escaped surrogate pairs.
// 32 MiB also admits the bounded 300-page envelope; larger engine output is refused.
pub const FRAME_CAP: usize = 32 * 1024 * 1024;
// No .md (#1711): the engine image has no Markdown reader and core reads Markdown as text.
pub const FORMATS: &[&str] = &[
    ".bmp", ".csv", ".docx", ".epub", ".htm", ".html", ".jpeg", ".jpg", ".odp", ".ods", ".odt",
    ".pdf", ".png", ".pptx", ".tif", ".tiff", ".xlsx",
];

/// Who applies the extraction policy (page statuses, caps, the native-text fallback, OCR marks, figure
/// caps). Production is always [`Policy::Rust`]: the worker runs services docling/engine.py's `raw`
/// (the engine's sizes only; its text comes in capped slices, one per later call) and crates/docling-extract applies the
/// policy here. [`Policy::Python`] (the retired extract.py's `extract`, whose reply was the answer) is
/// kept only so the transport tests can still drive the pinned Python reference; nothing in the
/// environment selects it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    Python,
    Rust,
}
impl Policy {
    /// The worker's `module:function`.
    pub fn target(self) -> &'static str {
        match self {
            Self::Python => "extract:extract",
            Self::Rust => "engine:raw",
        }
    }
}

/// Shared bearer key material (#3096). Redacted in `Debug` and compared in constant time.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    /// Validate a bearer key: 1 to 256 printable ASCII bytes without whitespace.
    pub fn new(raw: &str) -> Result<Self, &'static str> {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.len() > 256
            || !trimmed.bytes().all(|b| (0x21..=0x7e).contains(&b))
        {
            return Err(
                "DOCLING_API_KEY must be 1 to 256 printable ASCII characters without spaces",
            );
        }
        Ok(Self(trimmed.to_owned()))
    }

    /// Constant-time comparison against a caller-supplied bearer token.
    pub fn matches(&self, candidate: &str) -> bool {
        constant_time_eq(self.0.as_bytes(), candidate.as_bytes())
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(std::hint::black_box(x ^ y));
    }
    std::hint::black_box(diff) == 0
}

/// Default Host allow-list for the internal Docling container and local health probes (#3096).
pub fn default_allowed_hosts() -> Vec<String> {
    vec![
        "docling".into(),
        "localhost".into(),
        "127.0.0.1".into(),
        "[::1]".into(),
    ]
}

/// Parse an optional `DOCLING_API_KEY` environment value. Unset or blank disables bearer auth
/// (for local/dev/rolling-upgrade compatibility); non-UTF-8 or malformed values fail closed
/// without echoing the value.
pub fn parse_api_key(raw: Option<std::ffi::OsString>) -> Result<Option<Secret>, &'static str> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let text = raw
        .into_string()
        .map_err(|_| "DOCLING_API_KEY must be valid UTF-8")?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    Secret::new(&text).map(Some)
}

/// Normalize a host-only allow-list entry (lowercase, no port, no whitespace/controls/path/userinfo).
fn normalize_allowed_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 255
        || !trimmed.bytes().all(|b| (0x21..=0x7e).contains(&b))
        || trimmed.contains(['/', '\\', '@', '?', '#'])
    {
        return None;
    }
    if trimmed.starts_with('[') {
        if !trimmed.ends_with(']') || trimmed.len() <= 2 {
            return None;
        }
        let inner = trimmed.get(1..trimmed.len() - 1)?;
        if inner.contains(['[', ']'])
            || !inner
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return None;
        }
        return Some(trimmed.to_ascii_lowercase());
    }
    if trimmed.contains(['[', ']']) {
        return None;
    }
    if trimmed.contains(':') {
        return trimmed
            .parse::<std::net::Ipv6Addr>()
            .ok()
            .map(|_| format!("[{}]", trimmed.to_ascii_lowercase()));
    }
    Some(trimmed.to_ascii_lowercase())
}

/// Parse an optional comma-separated `DOCLING_ALLOWED_HOSTS` allow-list (#3096).
/// Unset or blank leaves host allow-list enforcement off (for rolling upgrades across multi-host
/// deployments; missing, empty, duplicate, and malformed `Host` headers are still rejected).
/// Non-empty values are enforced strictly on every route including `/health`.
pub fn parse_allowed_hosts(
    raw: Option<std::ffi::OsString>,
) -> Result<Option<Vec<String>>, &'static str> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let text = raw
        .into_string()
        .map_err(|_| "DOCLING_ALLOWED_HOSTS must be valid UTF-8")?;
    if text.trim().is_empty() {
        return Ok(None);
    }
    let mut hosts = Vec::new();
    for entry in text.split(',') {
        if entry.trim().is_empty() {
            continue;
        }
        let host = normalize_allowed_host(entry)
            .ok_or("DOCLING_ALLOWED_HOSTS contains an invalid host entry")?;
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    if hosts.is_empty() {
        return Err("DOCLING_ALLOWED_HOSTS contains an invalid host entry");
    }
    Ok(Some(hosts))
}

/// Extract the lowercase host (without optional `:port`) from an HTTP `Host` header value.
fn parse_host_header(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches([' ', '\t']);
    if trimmed.is_empty()
        || trimmed.len() > 261
        || !trimmed.bytes().all(|b| (0x21..=0x7e).contains(&b))
        || trimmed.contains(['/', '\\', '@', '?', '#'])
    {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('[') {
        let (addr, after) = rest.split_once(']')?;
        if addr.is_empty()
            || !addr
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return None;
        }
        if !after.is_empty() {
            let port = after.strip_prefix(':')?;
            if port.is_empty()
                || port.len() > 5
                || !port.bytes().all(|b| b.is_ascii_digit())
                || port.parse::<u16>().ok().filter(|p| *p > 0).is_none()
            {
                return None;
            }
        }
        return Some(format!("[{}]", addr.to_ascii_lowercase()));
    }
    if trimmed.contains(['[', ']']) {
        return None;
    }
    let host = match trimmed.split_once(':') {
        Some((host, port)) => {
            if host.is_empty()
                || port.is_empty()
                || port.len() > 5
                || !port.bytes().all(|b| b.is_ascii_digit())
                || port.parse::<u16>().ok().filter(|p| *p > 0).is_none()
            {
                return None;
            }
            host
        }
        None => trimmed,
    };
    Some(host.to_ascii_lowercase())
}

#[derive(Clone)]
pub struct Config {
    pub python: PathBuf,
    pub directory: PathBuf,
    pub long_timeout: Duration,
    pub short_timeout: Duration,
    pub ready_timeout: Duration,
    pub body_timeout: Duration,
    pub header_timeout: Duration,
    /// #1867: the largest body of a ranged request.
    pub ranged_body_cap: usize,
    /// Always [`Policy::Rust`] in production.
    pub policy: Policy,
    /// The two values the policy reads from the environment (DOCLING_NATIVE_FALLBACK_MIN_CHARS,
    /// DOCLING_RANGED_MAX_BYTES), as extract.py read them.
    pub extract_settings: docling_extract::Settings,
    /// #3096: optional shared bearer key checked on non-health requests in constant time.
    pub api_key: Option<Secret>,
    /// #3096: optional lowercase hostnames/IPs accepted in the HTTP `Host` header
    /// (DNS-rebinding defense). `None` skips allow-list matching while still requiring a single
    /// syntactically valid `Host` header.
    pub allowed_hosts: Option<Vec<String>>,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("python", &self.python)
            .field("directory", &self.directory)
            .field("long_timeout", &self.long_timeout)
            .field("short_timeout", &self.short_timeout)
            .field("ready_timeout", &self.ready_timeout)
            .field("body_timeout", &self.body_timeout)
            .field("header_timeout", &self.header_timeout)
            .field("ranged_body_cap", &self.ranged_body_cap)
            .field("policy", &self.policy)
            .field("extract_settings", &self.extract_settings)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("allowed_hosts", &self.allowed_hosts)
            .finish()
    }
}

impl Config {
    pub fn production(directory: PathBuf) -> Self {
        Self {
            python: PathBuf::from("python"),
            directory,
            long_timeout: Duration::from_secs(3600),
            short_timeout: Duration::from_secs(600),
            ready_timeout: Duration::from_secs(30),
            body_timeout: Duration::from_secs(30),
            header_timeout: Duration::from_secs(30),
            ranged_body_cap: std::env::var("DOCLING_RANGED_MAX_BYTES")
                .ok()
                .and_then(|v| v.trim().parse::<usize>().ok())
                .filter(|v| *v > 0)
                .unwrap_or(RANGED_BODY_CAP),
            policy: Policy::Rust,
            extract_settings: docling_extract::Settings::from_env(),
            api_key: None,
            allowed_hosts: None,
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Unavailable,
    Conversion,
    Timeout,
    Cancelled,
}

struct Process {
    child: Child,
    input: ChildStdin,
    output: ChildStdout,
    group: nix::unistd::Pid,
    killed: bool,
}
impl Process {
    fn signal(&mut self) {
        if !self.killed {
            // Only this owned, unreaped child group is targeted. Signal before reap,
            // so its PID cannot already have been recycled by the operating system.
            let _ = nix::sys::signal::killpg(self.group, nix::sys::signal::Signal::SIGKILL);
            self.killed = true;
        }
    }
    async fn stop(mut self) {
        self.signal();
        let _ = tokio::time::timeout(Duration::from_secs(10), self.child.wait()).await;
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        self.signal();
    }
}

/// sbstndalton/noevia#2244: the worker's heartbeat, which `/health` reports while the worker itself is held by a
/// conversion: whether a conversion is active and how long ago the worker last showed progress. Progress is a
/// frame from the worker child, or (sampled when `/health` is asked) growth of the child's CPU time: a long
/// conversion sends no frame until it is done but computes all along, while a hung worker does neither.
#[derive(Default)]
pub struct Heartbeat(std::sync::Mutex<Beat>);
#[derive(Default)]
struct Beat {
    /// When the active conversion last showed progress; `None` when no conversion is active.
    mark: Option<Instant>,
    /// The worker child's PID and its CPU time when last sampled.
    child: Option<(i32, Option<u64>)>,
}
impl Heartbeat {
    fn beat(&self) -> std::sync::MutexGuard<'_, Beat> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn progress(&self) {
        let mut beat = self.beat();
        if beat.mark.is_some() {
            beat.mark = Some(Instant::now());
        }
    }
    fn child(&self, pid: Option<i32>) {
        self.beat().child = pid.map(|pid| (pid, cpu_ticks(pid)));
    }
    /// `{"active": bool, "idleMs": number | null}`: the milliseconds since the active conversion last showed
    /// progress, `null` when none is active.
    pub fn report(&self) -> Value {
        let mut beat = self.beat();
        let Some(mark) = beat.mark else {
            return json!({"active": false, "idleMs": null});
        };
        let mut mark = mark;
        if let Some((pid, seen)) = beat.child {
            let now = cpu_ticks(pid);
            if now.is_some() && now != seen {
                mark = Instant::now();
                beat.mark = Some(mark);
                beat.child = Some((pid, now));
            }
        }
        let idle = u64::try_from(mark.elapsed().as_millis()).unwrap_or(u64::MAX);
        json!({"active": true, "idleMs": idle})
    }
}
/// Marks a conversion active for as long as it lives, including when its future is dropped mid-way.
struct Active<'a>(&'a Heartbeat);
impl<'a> Active<'a> {
    fn begin(heartbeat: &'a Heartbeat) -> Self {
        heartbeat.beat().mark = Some(Instant::now());
        Self(heartbeat)
    }
}
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.beat().mark = None;
    }
}
/// The CPU time (user and system, with that of reaped children) of process `pid`, in clock ticks, from
/// `/proc/<pid>/stat`; `None` where there is no such file.
fn cpu_ticks(pid: i32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name may hold spaces and parentheses; the fields that follow come after the last ')'.
    let (_, fields) = stat.rsplit_once(')')?;
    // After the name: state is field 3, so utime, stime, cutime and cstime (14-17) are the 12th-15th here.
    fields
        .split_whitespace()
        .skip(11)
        .take(4)
        .map(|n| n.parse::<u64>().ok())
        .sum()
}

pub struct Worker {
    config: Config,
    process: Option<Process>,
    heartbeat: std::sync::Arc<Heartbeat>,
}
impl Worker {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            process: None,
            heartbeat: std::sync::Arc::default(),
        }
    }
    /// What `/health` reads while this worker is busy.
    pub fn heartbeat(&self) -> std::sync::Arc<Heartbeat> {
        std::sync::Arc::clone(&self.heartbeat)
    }
    pub async fn stop(&mut self) {
        if let Some(process) = self.process.take() {
            self.heartbeat.child(None);
            process.stop().await;
        }
    }
    async fn start(&mut self, deadline: Instant) -> Result<(), Failure> {
        let mut child = Command::new(&self.config.python)
            .arg(self.config.directory.join("isolated_worker.py"))
            .args(["--stdout-replies", self.config.policy.target()])
            .current_dir(&self.config.directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| Failure::Unavailable)?;
        let pid = child
            .id()
            .and_then(|n| i32::try_from(n).ok())
            .ok_or(Failure::Unavailable)?;
        let input = child.stdin.take().ok_or(Failure::Unavailable)?;
        let output = child.stdout.take().ok_or(Failure::Unavailable)?;
        let process = Process {
            child,
            input,
            output,
            group: nix::unistd::Pid::from_raw(pid),
            killed: false,
        };
        self.process = Some(process);
        self.heartbeat.child(Some(pid));
        let process = self.process.as_mut().ok_or(Failure::Unavailable)?;
        let ready_deadline = Instant::now()
            .checked_add(self.config.ready_timeout)
            .unwrap_or(deadline);
        let ready = frame(&mut process.output, deadline.min(ready_deadline), 64).await;
        if ready != Ok(json!({"ready":true})) {
            self.stop().await;
            return Err(
                if ready == Err(Failure::Timeout) && deadline <= ready_deadline {
                    Failure::Timeout
                } else {
                    Failure::Unavailable
                },
            );
        }
        Ok(())
    }
    pub async fn convert(
        &mut self,
        path: &std::path::Path,
        name: &str,
        deadline: Instant,
    ) -> Result<Value, Failure> {
        self.convert_with(path, name, false, deadline).await
    }
    /// `figures` (sbstndalton/noevia#1726, multimodal RAG): ask the engine for the document's
    /// figures too. Without it the request line is byte-for-byte what it always was.
    pub async fn convert_with(
        &mut self,
        path: &std::path::Path,
        name: &str,
        figures: bool,
        deadline: Instant,
    ) -> Result<Value, Failure> {
        self.convert_range(path, name, figures, None, deadline)
            .await
    }
    /// #1867: `pages` (first, last) converts only that page range of a PDF. Without it the request
    /// line is byte-for-byte what it always was.
    pub async fn convert_range(
        &mut self,
        path: &std::path::Path,
        name: &str,
        figures: bool,
        pages: Option<(u64, u64)>,
        deadline: Instant,
    ) -> Result<Value, Failure> {
        let heartbeat = self.heartbeat();
        let _active = Active::begin(&heartbeat);
        // Probe idle stdout without waiting or reaping. EOF means the warm worker
        // died; unsolicited bytes violate framing. Cleanup precedes a fresh start.
        // Never try_wait/reap before group cleanup: descendants may still exist.
        if let Some(process) = self.process.as_mut() {
            use std::{pin::Pin, task::Poll};
            use tokio::io::{AsyncRead, ReadBuf};
            let stale = std::future::poll_fn(|cx| {
                let mut bytes = [0_u8; 1];
                let mut buffer = ReadBuf::new(&mut bytes);
                Poll::Ready(
                    Pin::new(&mut process.output)
                        .poll_read(cx, &mut buffer)
                        .is_ready(),
                )
            })
            .await;
            if stale {
                self.stop().await;
            }
        }
        if self.process.is_none() {
            self.start(deadline).await?;
        }
        let mut request = json!({"path":path,"name":name});
        if let Some(object) = request.as_object_mut() {
            if figures {
                object.insert("figures".into(), json!(true));
            }
            if let Some((first, last)) = pages {
                object.insert("pages".into(), json!([first, last]));
            }
        }
        let value = match self.exchange(&request, deadline).await? {
            Reply::Ok(value) => value,
            Reply::Error => return Err(Failure::Conversion),
        };
        match self.config.policy {
            Policy::Python => Ok(value),
            Policy::Rust => {
                let mut released = false;
                let result = self
                    .apply_policy(value, name, figures, pages, deadline, &mut released)
                    .await;
                // #3103: after the worker returns a raw conversion, its in-memory cache holds page
                // text, native layers and pictures. Every terminal failure path must either confirm
                // `{"release": true}` within the request deadline or stop the worker before returning.
                if result.is_err() && !released {
                    self.release_or_stop(deadline).await;
                }
                result
            }
        }
    }

    /// One request line, one reply frame. `{"ok": value}` and `{"error": true}` keep the warm worker;
    /// anything else (or a broken pipe, a bad frame, the deadline) stops it.
    async fn exchange(&mut self, request: &Value, deadline: Instant) -> Result<Reply, Failure> {
        let request = serde_json::to_vec(request).map_err(|_| Failure::Conversion)?;
        if request.len() > 4096 {
            return Err(Failure::Conversion);
        }
        let process = self.process.as_mut().ok_or(Failure::Unavailable)?;
        let result = async {
            process
                .input
                .write_all(&request)
                .await
                .map_err(|_| Failure::Unavailable)?;
            process
                .input
                .write_all(b"\n")
                .await
                .map_err(|_| Failure::Unavailable)?;
            process
                .input
                .flush()
                .await
                .map_err(|_| Failure::Unavailable)?;
            frame(&mut process.output, deadline, FRAME_CAP).await
        };
        let reply = timeout_at(deadline, result)
            .await
            .map_err(|_| Failure::Timeout)
            .and_then(|v| v);
        if reply.is_ok() {
            self.heartbeat.progress();
        }
        match reply {
            Ok(Value::Object(mut object)) if object.len() == 1 && object.contains_key("ok") => {
                Ok(Reply::Ok(object.remove("ok").ok_or(Failure::Conversion)?))
            }
            Ok(value) if value == json!({"error":true}) => Ok(Reply::Error),
            Ok(_) => {
                self.stop().await;
                Err(Failure::Conversion)
            }
            Err(error) => {
                self.stop().await;
                Err(error)
            }
        }
    }
}

enum Reply {
    Ok(Value),
    Error,
}

impl Worker {
    /// Confirm that the worker dropped its cached document within `deadline`, or stop it so no
    /// cached document data outlives a failed conversion (#3103).
    async fn release_or_stop(&mut self, deadline: Instant) {
        if self.process.is_none() {
            return;
        }
        let confirmed = matches!(
            self.exchange(&json!({"release": true}), deadline).await,
            Ok(Reply::Ok(Value::Null))
        );
        if !confirmed {
            self.stop().await;
        }
    }

    /// The engine's raw results through docling-extract, giving the value extract.py's `extract` would
    /// have answered. The raw reply holds sizes only; the text comes in slices, one request line and one
    /// reply frame each, in the order the policy ([`docling_extract::raw::Plan`]) asks for them: at most
    /// one page cap of a page, then the pictures the figure caps still allow (`{"picture": i}` and, for
    /// those it would encode, `{"png": i}`), and last `{"release": true}`, which drops the conversion's
    /// cache in the worker. Every step is under the request's deadline. A reply that is not the shape
    /// asked for is a conversion failure (the caller confirms `{"release": true}` within the deadline
    /// or stops the worker so cached document data never outlives the request, #3103), except that
    /// `{"error": true}` to a `png` request only skips that picture, as extract.py does.
    async fn apply_policy(
        &mut self,
        value: Value,
        name: &str,
        figures: bool,
        pages: Option<(u64, u64)>,
        deadline: Instant,
        released: &mut bool,
    ) -> Result<Value, Failure> {
        use docling_extract::raw::{Ask, Plan, RawConversion, Step};
        let raw: RawConversion = serde_json::from_value(value).map_err(|_| Failure::Conversion)?;
        let pages = match pages {
            Some((first, last)) => Some((
                i64::try_from(first).map_err(|_| Failure::Conversion)?,
                i64::try_from(last).map_err(|_| Failure::Conversion)?,
            )),
            None => None,
        };
        let mut plan = Plan::new(raw, &self.config.extract_settings, name, figures, pages)
            .map_err(|_| Failure::Conversion)?;
        loop {
            let ask = match plan.step() {
                Step::Done(extracted) => {
                    return serde_json::to_value(extracted).map_err(|_| Failure::Conversion)
                }
                Step::Need(ask) => ask,
            };
            let answered = match self.exchange(&ask.request(), deadline).await? {
                Reply::Ok(value) => plan.answer(value),
                Reply::Error => plan.fail(),
            };
            if answered.is_err() {
                if ask == Ask::Release {
                    // The worker did not acknowledge the drop: its cache state is unknown.
                    self.stop().await;
                    *released = true;
                }
                return Err(Failure::Conversion);
            }
            if ask == Ask::Release {
                *released = true;
            }
        }
    }
}

async fn frame(
    output: &mut (impl tokio::io::AsyncRead + Unpin),
    deadline: Instant,
    cap: usize,
) -> Result<Value, Failure> {
    let mut header = [0_u8; 4];
    timeout_at(deadline, output.read_exact(&mut header))
        .await
        .map_err(|_| Failure::Timeout)?
        .map_err(|_| Failure::Conversion)?;
    let count = usize::try_from(u32::from_be_bytes(header)).map_err(|_| Failure::Conversion)?;
    if count == 0 || count > cap {
        return Err(Failure::Conversion);
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(count)
        .map_err(|_| Failure::Conversion)?;
    bytes.resize(count, 0);
    timeout_at(deadline, output.read_exact(&mut bytes))
        .await
        .map_err(|_| Failure::Timeout)?
        .map_err(|_| Failure::Conversion)?;
    bounded_json(&bytes)
}

fn bounded_json(bytes: &[u8]) -> Result<Value, Failure> {
    // Bound parsed-tree overhead before serde allocates it. Count structural
    // punctuation outside strings; the fixed engine envelope uses < 4,000.
    let mut string = false;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut punctuation = 0usize;
    for byte in bytes {
        if string {
            if escaped {
                escaped = false;
            } else if *byte == b'\\' {
                escaped = true;
            } else if *byte == b'"' {
                string = false;
            }
        } else {
            match byte {
                b'"' => string = true,
                b'{' | b'[' => {
                    depth = depth.checked_add(1).ok_or(Failure::Conversion)?;
                    punctuation += 1;
                }
                b'}' | b']' => {
                    depth = depth.checked_sub(1).ok_or(Failure::Conversion)?;
                    punctuation += 1;
                }
                b',' | b':' => punctuation += 1,
                _ => (),
            }
            if depth > 32 || punctuation > 20_000 {
                return Err(Failure::Conversion);
            }
        }
    }
    serde_json::from_slice(bytes).map_err(|_| Failure::Conversion)
}

pub async fn serve(listener: tokio::net::TcpListener, config: Config) -> std::io::Result<()> {
    serve_with_shutdown(listener, config, std::future::pending()).await
}
pub async fn serve_with_shutdown(
    listener: tokio::net::TcpListener,
    config: Config,
    shutdown: impl std::future::Future<Output = ()>,
) -> std::io::Result<()> {
    use std::sync::Arc;
    let connections = Arc::new(tokio::sync::Semaphore::new(CONNECTION_CAP));
    let header_timeout = config.header_timeout;
    let ranged_cap = config.ranged_body_cap;
    let security = Arc::new(Security {
        api_key: config.api_key.clone(),
        allowed_hosts: config.allowed_hosts.clone(),
    });
    let worker = Worker::new(config);
    let heartbeat = worker.heartbeat();
    let worker = Arc::new(tokio::sync::Mutex::new(worker));
    let mut tasks = tokio::task::JoinSet::new();
    tokio::pin!(shutdown);
    loop {
        let accepted = tokio::select! {
            _=&mut shutdown => break,
            done=tasks.join_next(), if !tasks.is_empty() => {let _=done;continue;},
            accepted=listener.accept()=>accepted,
        };
        let (socket, _) = accepted?;
        let Ok(permit) = connections.clone().try_acquire_owned() else {
            drop(socket);
            continue;
        };
        let (worker, heartbeat) = (worker.clone(), heartbeat.clone());
        let security = security.clone();
        tasks.spawn(async move {
            let _permit = permit;
            let _ = connection(
                socket,
                worker,
                &heartbeat,
                header_timeout,
                ranged_cap,
                security,
            )
            .await;
        });
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    worker.lock().await.stop().await;
    Ok(())
}

const INVALID: &str = "Invalid document size or name.";
const BUSY: &str = "Document extraction is busy; refresh to retry.";
const UNAVAILABLE: &str = "Document extraction is unavailable; refresh to retry.";
const TIMEOUT: &str =
    "This document took longer than its processing time limit to read; the original is retained.";
const CONVERSION: &str =
    "This document could not be read within its processing limits; the original is retained.";

struct Security {
    api_key: Option<Secret>,
    allowed_hosts: Option<Vec<String>>,
}

struct Headers {
    method: String,
    path: String,
    host: Option<String>,
    duplicate_host: bool,
    authorization: Option<String>,
    duplicate_authorization: bool,
    length: Option<String>,
    name: Option<String>,
    /// #1726: `X-Document-Figures: 1`.
    figures: bool,
    /// #1867: the first `X-Document-Pages`.
    pages: Option<String>,
}
/// Why a request was refused before its headers were read: `head` when it was a HEAD request,
/// whose answer never carries a body.
struct Refused {
    head: bool,
}
async fn headers(socket: &mut tokio::net::TcpStream) -> Result<Headers, Refused> {
    // Read only the header, never speculative body bytes before admission. Bounded
    // one-byte reads also keep EOF monitoring independent of a buffering HTTP layer.
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(16 * 1024)
        .map_err(|_| Refused { head: false })?;
    while !bytes.ends_with(b"\r\n\r\n") {
        if bytes.len() == 16 * 1024 {
            return Err(Refused {
                head: bytes.starts_with(b"HEAD "),
            });
        }
        match socket.read_u8().await {
            Ok(byte) => bytes.push(byte),
            Err(_) => {
                return Err(Refused {
                    head: bytes.starts_with(b"HEAD "),
                })
            }
        }
    }
    let head = bytes.starts_with(b"HEAD ");
    parse_headers(bytes).map_err(|()| Refused { head })
}
fn parse_headers(bytes: Vec<u8>) -> Result<Headers, ()> {
    let mut text = String::new();
    text.try_reserve_exact(bytes.len().checked_mul(2).ok_or(())?)
        .map_err(|_| ())?;
    for byte in bytes {
        text.push(char::from(byte));
    }
    let mut lines = text.split("\r\n");
    let mut request = lines.next().ok_or(())?.split_whitespace();
    let method = request.next().ok_or(())?.to_owned();
    let path = request.next().ok_or(())?.to_owned();
    let path = if path.starts_with("//") {
        format!("/{}", path.trim_start_matches('/'))
    } else {
        path
    };
    if !matches!(request.next(), Some("HTTP/1.0" | "HTTP/1.1")) || request.next().is_some() {
        return Err(());
    }
    let mut result = Headers {
        method,
        path,
        host: None,
        duplicate_host: false,
        authorization: None,
        duplicate_authorization: false,
        length: None,
        name: None,
        figures: false,
        pages: None,
    };
    let mut figures = None;
    for (count, line) in lines.filter(|line| !line.is_empty()).enumerate() {
        if count >= 99 {
            return Err(());
        }
        // sbstndalton/noevia#1071: an obs-fold continuation line (leading space or tab) is
        // refused (RFC 9112 5.2), not read as a header of its own. The retired Python server
        // appended it to the previous header's value instead.
        if line.starts_with([' ', '\t']) {
            return Err(());
        }
        let (key, value) = line.split_once(':').ok_or(())?;
        if key.eq_ignore_ascii_case("content-length") && result.length.is_none() {
            result.length = Some(value.trim_start_matches([' ', '\t']).to_owned());
        }
        if key.eq_ignore_ascii_case("x-document-name") && result.name.is_none() {
            result.name = Some(value.trim_start_matches([' ', '\t']).to_owned());
        }
        if key.eq_ignore_ascii_case("x-document-pages") && result.pages.is_none() {
            result.pages = Some(value.to_owned());
        }
        // #1071: like every other header here, the first X-Document-Figures counts, and only an
        // exact `1` after the leading spaces and tabs (what the Python server read) asks for figures.
        if key.eq_ignore_ascii_case("x-document-figures") && figures.is_none() {
            figures = Some(value.trim_start_matches([' ', '\t']) == "1");
        }
        if key.eq_ignore_ascii_case("host") {
            if result.host.is_some() {
                result.duplicate_host = true;
            } else {
                result.host = Some(value.to_owned());
            }
        }
        if key.eq_ignore_ascii_case("authorization") {
            if result.authorization.is_some() {
                result.duplicate_authorization = true;
            } else {
                result.authorization = Some(value.to_owned());
            }
        }
        if key.eq_ignore_ascii_case("transfer-encoding") {
            return Err(());
        }
    }
    result.figures = figures.unwrap_or(false);
    Ok(result)
}
/// (first, last) from an X-Document-Pages value "first-last": Ok(None) when absent or empty, Err when
/// invalid. ASCII digits only, at most six each, first >= 1, at most MAX_RANGE_PAGES pages.
fn page_range(raw: Option<&str>) -> Result<Option<(u64, u64)>, ()> {
    let value = raw.unwrap_or("").trim_matches([' ', '\t']);
    if value.is_empty() {
        return Ok(None);
    }
    let (first, last) = value.split_once('-').ok_or(())?;
    let number = |part: &str| {
        if part.is_empty() || part.len() > 6 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(());
        }
        part.parse::<u64>().map_err(|_| ())
    };
    let (first, last) = (number(first)?, number(last)?);
    if first < 1 || first > last || last - first >= MAX_RANGE_PAGES {
        return Err(());
    }
    Ok(Some((first, last)))
}
type Selection<'a> = (usize, &'a str, String, Option<(u64, u64)>);
fn selection(headers: &Headers, ranged_cap: usize) -> Option<Selection<'_>> {
    let pages = page_range(headers.pages.as_deref()).ok()?;
    let cap = if pages.is_some() {
        ranged_cap
    } else {
        BODY_CAP
    };
    let length = headers.length.as_deref().unwrap_or("0").trim();
    let length = length.strip_prefix('+').unwrap_or(length);
    let mut size = 0usize;
    let mut previous_digit = false;
    for byte in length.bytes() {
        if byte == b'_' && previous_digit {
            previous_digit = false;
            continue;
        }
        if !byte.is_ascii_digit() {
            return None;
        }
        size = size
            .checked_mul(10)?
            .checked_add(usize::from(byte - b'0'))?;
        if size > cap {
            return None;
        }
        previous_digit = true;
    }
    if !previous_digit {
        return None;
    }
    let name = headers.name.as_deref()?;
    // A range is for PDFs only (the Python worker's `name.lower().endswith(".pdf")`).
    if pages.is_some() && !name.to_lowercase().ends_with(".pdf") {
        return None;
    }
    if size == 0
        || size > cap
        || name.is_empty()
        || name.chars().count() > 200
        || name.contains(['/', '\\'])
    {
        return None;
    }
    let suffix = name
        .rsplit_once('.')
        .map(|(_, suffix)| format!(".{}", suffix.to_lowercase()))
        .unwrap_or_default();
    Some((size, name, suffix, pages))
}
async fn reply(
    socket: &mut tokio::net::TcpStream,
    status: u16,
    body: Value,
) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(&body)?;
    reply_bytes(socket, status, "application/json", &bytes, false).await
}
async fn reply_bytes(
    socket: &mut tokio::net::TcpStream,
    status: u16,
    content_type: &str,
    bytes: &[u8],
    omit: bool,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        503 => "Service Unavailable",
        501 => "Not Implemented",
        _ => "Error",
    };
    let auth_challenge = if status == 401 {
        "WWW-Authenticate: Bearer\r\n"
    } else {
        ""
    };
    let header = format!("HTTP/1.0 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{auth_challenge}Connection: close\r\n\r\n", bytes.len());
    let mut response = Vec::new();
    response
        .try_reserve_exact(
            header
                .len()
                .checked_add(bytes.len())
                .ok_or_else(|| std::io::Error::other("response limit"))?,
        )
        .map_err(|_| std::io::Error::other("response allocation"))?;
    response.extend_from_slice(header.as_bytes());
    if !omit {
        response.extend_from_slice(bytes);
    }
    tokio::time::timeout(Duration::from_secs(30), socket.write_all(&response))
        .await
        .map_err(|_| std::io::Error::other("response deadline"))?
}
enum Received {
    Incomplete,
    Storage,
}
/// Copy exactly `size` body bytes from the socket to `path`, CHUNK at a time: Incomplete when the body
/// ends early, a read stalls `idle`, or `deadline` passes; Storage when the file cannot be written.
async fn receive(
    socket: &mut tokio::net::TcpStream,
    path: &std::path::Path,
    size: usize,
    idle: Duration,
    deadline: Instant,
) -> Result<(), Received> {
    let mut file = tokio::fs::File::create(path)
        .await
        .map_err(|_| Received::Storage)?;
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(CHUNK.min(size))
        .map_err(|_| Received::Storage)?;
    buffer.resize(CHUNK.min(size), 0);
    let mut received = 0usize;
    while received < size {
        let want = CHUNK.min(size - received);
        let read_by = deadline.min(Instant::now().checked_add(idle).unwrap_or(deadline));
        let count = match timeout_at(
            read_by,
            socket.read(buffer.get_mut(..want).ok_or(Received::Storage)?),
        )
        .await
        {
            Ok(Ok(count)) if count > 0 => count,
            _ => return Err(Received::Incomplete),
        };
        timeout_at(
            deadline,
            file.write_all(buffer.get(..count).ok_or(Received::Storage)?),
        )
        .await
        .map_err(|_| Received::Storage)?
        .map_err(|_| Received::Storage)?;
        received += count;
    }
    file.flush().await.map_err(|_| Received::Storage)
}
fn host_allowed(headers: &Headers, allowed_hosts: Option<&[String]>) -> bool {
    if headers.duplicate_host {
        return false;
    }
    let Some(raw) = headers.host.as_deref() else {
        return false;
    };
    let Some(host) = parse_host_header(raw) else {
        return false;
    };
    match allowed_hosts {
        None => true,
        Some(allowed) => allowed.iter().any(|entry| entry == &host),
    }
}

fn bearer_authorized(headers: &Headers, expected: &Secret) -> bool {
    if headers.duplicate_authorization {
        return false;
    }
    let Some(raw) = headers.authorization.as_deref() else {
        return false;
    };
    let trimmed = raw.trim_matches([' ', '\t']);
    let Some((scheme, token)) = trimmed.split_once(' ') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("bearer")
        || token.is_empty()
        || !token.bytes().all(|b| (0x21..=0x7e).contains(&b))
    {
        return false;
    }
    expected.matches(token)
}

/// #3097: never echo arbitrary caller-supplied suffixes in a 415 reply; echo only an ASCII
/// alphanumeric extension of at most 16 characters, otherwise return a fixed message.
fn unsupported_format_error(suffix: &str) -> String {
    if suffix.is_empty() {
        return "This worker cannot read files without an extension.".into();
    }
    if let Some(ext) = suffix.strip_prefix('.') {
        if (1..=16).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return format!("This worker cannot read .{ext}.");
        }
    }
    "This worker cannot read this file format.".into()
}

async fn connection(
    mut socket: tokio::net::TcpStream,
    worker: std::sync::Arc<tokio::sync::Mutex<Worker>>,
    heartbeat: &Heartbeat,
    header_timeout: Duration,
    ranged_cap: usize,
    security: std::sync::Arc<Security>,
) -> std::io::Result<()> {
    let parsed = tokio::time::timeout(header_timeout, headers(&mut socket)).await;
    let headers = match parsed {
        Ok(Ok(headers)) => headers,
        Ok(Err(Refused { head })) => {
            let bytes = serde_json::to_vec(&json!({"error":INVALID}))?;
            return reply_bytes(&mut socket, 400, "application/json", &bytes, head).await;
        }
        Err(_) => return reply(&mut socket, 400, json!({"error":INVALID})).await,
    };
    let is_head = headers.method == "HEAD";
    // #3096: Host header validation and opt-in allow-list check on every request before any work.
    if !host_allowed(&headers, security.allowed_hosts.as_deref()) {
        return reply_bytes(
            &mut socket,
            403,
            "application/json",
            br#"{"error":"Forbidden"}"#,
            is_head,
        )
        .await;
    }
    // #3096: shared bearer secret check before any work (GET /health stays open for the local
    // container HEALTHCHECK probe, still protected by the Host allow-list above).
    if !(headers.method == "GET" && headers.path == "/health") {
        if let Some(expected) = security.api_key.as_ref() {
            if !bearer_authorized(&headers, expected) {
                return reply_bytes(
                    &mut socket,
                    401,
                    "application/json",
                    br#"{"error":"Unauthorized"}"#,
                    is_head,
                )
                .await;
            }
        }
    }
    if headers.method == "GET" {
        return reply(
            &mut socket,
            if headers.path == "/health" { 200 } else { 404 },
            if headers.path == "/health" {
                // #1867: `ranges` and the ranged body cap; core asks before it sends a range. #2244: `worker`, the
                // heartbeat, so a client can give up on a conversion whose worker has stopped making progress.
                json!({"service":"docling","formats":FORMATS,"ranges":true,"rangedMaxBytes":ranged_cap,"worker":heartbeat.report()})
            } else {
                json!({"service":"docling"})
            },
        )
        .await;
    }
    if headers.method != "POST" {
        let method = headers
            .method
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let body=format!("<!DOCTYPE HTML>\n<html lang=\"en\">\n    <head>\n        <meta charset=\"utf-8\">\n        <title>Error response</title>\n    </head>\n    <body>\n        <h1>Error response</h1>\n        <p>Error code: 501</p>\n        <p>Message: Unsupported method ('{method}').</p>\n        <p>Error code explanation: 501 - Server does not support this operation.</p>\n    </body>\n</html>\n");
        return reply_bytes(
            &mut socket,
            501,
            "text/html;charset=utf-8",
            body.as_bytes(),
            headers.method == "HEAD",
        )
        .await;
    }
    if headers.path != "/extract" {
        return reply(&mut socket, 404, json!({"error":"not found"})).await;
    }
    let Some((size, name, suffix, pages)) = selection(&headers, ranged_cap) else {
        return reply(&mut socket, 400, json!({"error":INVALID})).await;
    };
    let Ok(mut worker) = worker.try_lock() else {
        return reply(&mut socket, 503, json!({"error":BUSY})).await;
    };
    let directory = tempfile::Builder::new()
        .prefix("noevia-docling-")
        .tempdir()?;
    let path = directory.path().join(format!("input{suffix}"));
    // Streamed to the temp file a chunk at a time (#1867), so a large ranged body is never held whole.
    let overall = worker
        .config
        .body_timeout
        .checked_add(Duration::from_secs((size / BODY_RATE) as u64));
    let Some(body_deadline) = overall.and_then(|d| Instant::now().checked_add(d)) else {
        drop(worker);
        return reply(&mut socket, 503, json!({"error":UNAVAILABLE})).await;
    };
    match receive(
        &mut socket,
        &path,
        size,
        worker.config.body_timeout,
        body_deadline,
    )
    .await
    {
        Ok(()) => (),
        Err(Received::Incomplete) => {
            drop(directory);
            drop(worker);
            return reply(
                &mut socket,
                400,
                json!({"error":"Incomplete document body."}),
            )
            .await;
        }
        Err(Received::Storage) => {
            drop(directory);
            drop(worker);
            return reply(&mut socket, 503, json!({"error":UNAVAILABLE})).await;
        }
    }
    if !FORMATS.contains(&suffix.as_str()) {
        drop(directory);
        drop(worker);
        return reply(
            &mut socket,
            415,
            json!({"error": unsupported_format_error(&suffix)}),
        )
        .await;
    }
    let duration = if matches!(suffix.as_str(), ".pdf" | ".tif" | ".tiff") {
        worker.config.long_timeout
    } else {
        worker.config.short_timeout
    };
    let Some(deadline) = Instant::now().checked_add(duration) else {
        drop(worker);
        return reply(&mut socket, 503, json!({"error":UNAVAILABLE})).await;
    };
    // A direct socket read observes full close AND shutdown(SHUT_WR), even while
    // conversion has no HTTP body left to read. Extra pipelined bytes are refused.
    let mut probe = [0_u8; 1];
    let outcome = tokio::select! {
        biased;
        _ = socket.read(&mut probe) => Err(Failure::Cancelled),
        result = worker.convert_range(&path, name, headers.figures, pages, deadline) => result,
    };
    if outcome == Err(Failure::Cancelled) {
        worker.stop().await;
    }
    drop(directory);
    drop(worker); // Release the single conversion slot BEFORE writing any answer.
    match outcome {
        Ok(body) => reply(&mut socket, 200, body).await,
        Err(Failure::Cancelled) => Ok(()),
        Err(error) => reply(&mut socket, match error {Failure::Unavailable => 503, _ => 422}, json!({"error":match error {Failure::Unavailable => UNAVAILABLE, Failure::Timeout => TIMEOUT, _ => CONVERSION}})).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parsed(block: &str) -> Result<Headers, ()> {
        parse_headers(block.as_bytes().to_vec())
    }
    #[test]
    fn first_exact_figures_header_counts() {
        let request = |fields: &str| {
            parsed(&format!("POST /extract HTTP/1.0\r\n{fields}\r\n"))
                .map(|h| h.figures)
                .unwrap_or_else(|()| unreachable!("well-framed"))
        };
        assert!(!request(""));
        assert!(request("X-Document-Figures: 1\r\n"));
        assert!(request("x-document-figures:\t 1\r\n"));
        assert!(!request("X-Document-Figures: 1 \r\n"));
        assert!(!request("X-Document-Figures: 01\r\n"));
        assert!(!request("X-Document-Figures: true\r\n"));
        assert!(request(
            "X-Document-Figures: 1\r\nX-Document-Figures: 0\r\n"
        ));
        assert!(!request(
            "X-Document-Figures: 0\r\nX-Document-Figures: 1\r\n"
        ));
        assert!(!request("X-Document-Figures:\r\nX-Document-Figures: 1\r\n"));
    }
    #[test]
    fn folded_header_lines_are_refused() {
        assert!(parsed("POST /extract HTTP/1.0\r\nX-Document-Name: a\r\n b.pdf\r\n\r\n").is_err());
        assert!(
            parsed("POST /extract HTTP/1.0\r\nX-A: a\r\n\tX-Document-Name: b.pdf\r\n\r\n").is_err()
        );
        assert!(parsed("POST /extract HTTP/1.0\r\nX-Document-Name: a b.pdf\r\n\r\n").is_ok());
    }
    #[tokio::test]
    async fn a_refused_head_request_gets_no_body() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| unreachable!("{e}"));
        let port = listener
            .local_addr()
            .unwrap_or_else(|e| unreachable!("{e}"))
            .port();
        let server = tokio::spawn(serve(listener, Config::production(std::env::temp_dir())));
        for (request, head) in [
            (&b"HEAD /extract HTTP/1.0\r\nX-Bad\r\n\r\n"[..], true),
            (&b"HEAD /extract HTTP/1.0\r\nX-A: a\r\n b\r\n\r\n"[..], true),
            (&b"POST /extract HTTP/1.0\r\nX-Bad\r\n\r\n"[..], false),
        ] {
            let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap_or_else(|e| unreachable!("{e}"));
            socket
                .write_all(request)
                .await
                .unwrap_or_else(|e| unreachable!("{e}"));
            let mut bytes = Vec::new();
            tokio::time::timeout(Duration::from_secs(5), socket.read_to_end(&mut bytes))
                .await
                .unwrap_or_else(|e| unreachable!("{e}"))
                .unwrap_or_else(|e| unreachable!("{e}"));
            let text = String::from_utf8_lossy(&bytes);
            assert!(text.starts_with("HTTP/1.0 400 "), "{text}");
            assert!(text.contains("Content-Type: application/json\r\n"));
            assert!(text.contains("Content-Length: 42\r\n"));
            let body = text
                .split_once("\r\n\r\n")
                .map(|(_, b)| b)
                .unwrap_or_default();
            assert_eq!(
                body,
                if head {
                    ""
                } else {
                    r#"{"error":"Invalid document size or name."}"#
                }
            );
        }
        server.abort();
    }
    #[tokio::test]
    async fn fragmented_truncated_and_oversized_frames() {
        let payload = br#"{"ready":true}"#;
        let (mut writer, mut reader) = tokio::io::duplex(2);
        let job = tokio::spawn(async move {
            for byte in (payload.len() as u32)
                .to_be_bytes()
                .into_iter()
                .chain(payload.iter().copied())
            {
                writer
                    .write_all(&[byte])
                    .await
                    .unwrap_or_else(|e| unreachable!("{e}"));
            }
        });
        assert_eq!(
            frame(&mut reader, Instant::now() + Duration::from_secs(1), 64).await,
            Ok(json!({"ready":true}))
        );
        job.await.unwrap_or_else(|e| unreachable!("{e}"));
        for bytes in [
            vec![0, 0],
            vec![0, 0, 0, 10, b'{'],
            vec![0, 0, 1, 0],
            vec![0, 0, 0, 0],
            vec![0, 0, 0, 1, b'x'],
        ] {
            assert_eq!(
                frame(
                    &mut bytes.as_slice(),
                    Instant::now() + Duration::from_secs(1),
                    64
                )
                .await,
                Err(Failure::Conversion)
            );
        }
    }
    #[test]
    fn page_ranges_are_strict_and_pdf_only() {
        assert_eq!(page_range(None), Ok(None));
        assert_eq!(page_range(Some(" \t")), Ok(None));
        assert_eq!(page_range(Some(" 3-9\t")), Ok(Some((3, 9))));
        assert_eq!(page_range(Some("1-200")), Ok(Some((1, 200))));
        assert_eq!(
            page_range(Some("999801-999999")),
            Ok(Some((999801, 999999)))
        );
        for bad in [
            "0-1",
            "3-2",
            "1-201",
            "a-b",
            "7",
            "-3",
            "1-2-3",
            "+1-2",
            "1 -2",
            "1-",
            "-",
            "1234567-1234568",
            "\u{663}-\u{664}",
            "\u{ff11}-\u{ff12}",
        ] {
            assert_eq!(page_range(Some(bad)), Err(()), "{bad:?}");
        }
        let headers = |length: &str, name: &str, pages: Option<&str>| Headers {
            method: "POST".into(),
            path: "/extract".into(),
            host: Some("localhost".into()),
            duplicate_host: false,
            authorization: None,
            duplicate_authorization: false,
            length: Some(length.into()),
            name: Some(name.into()),
            figures: false,
            pages: pages.map(str::to_owned),
        };
        let over = (BODY_CAP + 1).to_string();
        assert!(selection(&headers(&over, "x.pdf", None), RANGED_BODY_CAP).is_none());
        assert_eq!(
            selection(&headers(&over, "x.PDF", Some("2-3")), RANGED_BODY_CAP).map(|s| (s.0, s.3)),
            Some((BODY_CAP + 1, Some((2, 3))))
        );
        let beyond = (RANGED_BODY_CAP + 1).to_string();
        assert!(selection(&headers(&beyond, "x.pdf", Some("2-3")), RANGED_BODY_CAP).is_none());
        assert!(selection(&headers("1", "x.docx", Some("1-2")), RANGED_BODY_CAP).is_none());
        assert!(selection(&headers("1", "x.pdf", Some("0-2")), RANGED_BODY_CAP).is_none());
        assert_eq!(
            selection(&headers("1", "x.docx", Some("")), RANGED_BODY_CAP).map(|s| s.3),
            Some(None)
        );
    }
    proptest::proptest! {
        #[test]
        fn arbitrary_names_never_escape_input_bounds(name in ".{0,512}", length in 0usize..BODY_CAP+2) {
            let headers=Headers{method:"POST".into(),path:"/extract".into(),host:Some("localhost".into()),duplicate_host:false,authorization:None,duplicate_authorization:false,length:Some(length.to_string()),name:Some(name),figures:false,pages:None};
            if let Some((size,name,suffix,_))=selection(&headers, RANGED_BODY_CAP) {
                proptest::prop_assert!((1..=BODY_CAP).contains(&size));
                proptest::prop_assert!(!name.is_empty() && name.chars().count()<=200 && !name.contains(['/', '\\']));
                proptest::prop_assert!(suffix.is_empty() || suffix.starts_with('.'));
            }
        }
    }

    #[test]
    fn unsupported_format_error_sanitizes_suffix() {
        assert_eq!(
            unsupported_format_error(""),
            "This worker cannot read files without an extension."
        );
        assert_eq!(
            unsupported_format_error(".zip"),
            "This worker cannot read .zip."
        );
        assert_eq!(
            unsupported_format_error(".a123456789012345"),
            "This worker cannot read .a123456789012345."
        );
        for unsafe_suffix in [
            ".",
            ".md ",
            ".a1234567890123456",
            ".<script>alert(1)</script>",
            ".foo bar",
            ".a\"b",
            ".a\tb",
            ".café",
            ".tar.gz",
            ".pdf%00",
            "zip",
        ] {
            let msg = unsupported_format_error(unsafe_suffix);
            assert_eq!(
                msg, "This worker cannot read this file format.",
                "suffix {unsafe_suffix:?} should not be echoed"
            );
            if unsafe_suffix != "." {
                assert!(!msg.contains(unsafe_suffix));
            }
        }
    }

    #[test]
    fn host_and_bearer_validation_and_secret_redaction() {
        let secret =
            Secret::new("synthetic-docling-secret-42").unwrap_or_else(|e| unreachable!("{e}"));
        assert!(!format!("{secret:?}").contains("synthetic-docling-secret-42"));
        assert!(secret.matches("synthetic-docling-secret-42"));
        assert!(!secret.matches("synthetic-docling-secret-43"));
        assert!(!secret.matches("synthetic-docling-secret-4"));
        assert!(!secret.matches(""));

        let mut cfg = Config::production(std::env::temp_dir());
        cfg.api_key = Some(secret.clone());
        assert!(!format!("{cfg:?}").contains("synthetic-docling-secret-42"));

        for bad in ["bad key", "a\rb", "a\nb", &"x".repeat(257)] {
            let Err(err) = Secret::new(bad) else {
                unreachable!("expected invalid key")
            };
            assert!(!err.contains(bad), "error leaked key material: {err}");
        }
        assert!(parse_api_key(None)
            .unwrap_or_else(|e| unreachable!("{e}"))
            .is_none());
        assert!(parse_api_key(Some("  \t ".into()))
            .unwrap_or_else(|e| unreachable!("{e}"))
            .is_none());
        {
            use std::os::unix::ffi::OsStringExt;
            let raw = std::ffi::OsString::from_vec(vec![0xff, b's', b'e', b'c', b'r', b'e', b't']);
            let Err(err) = parse_api_key(Some(raw)) else {
                unreachable!("expected invalid utf-8 key")
            };
            assert!(!err.contains("secret"));
        }

        assert!(parse_allowed_hosts(None)
            .unwrap_or_else(|e| unreachable!("{e}"))
            .is_none());
        assert!(parse_allowed_hosts(Some("  \t ".into()))
            .unwrap_or_else(|e| unreachable!("{e}"))
            .is_none());
        assert!(parse_allowed_hosts(Some(",".into())).is_err());
        assert!(parse_allowed_hosts(Some("docling:8031".into())).is_err());

        // When allow-list is unset (rolling-upgrade opt-in), valid external Host headers pass,
        // while missing, empty, duplicate, and malformed Host headers are still rejected.
        let ext = parsed("GET /health HTTP/1.1\r\nHost: 10.250.0.133:18031\r\n\r\n")
            .unwrap_or_else(|()| unreachable!("valid headers"));
        assert!(host_allowed(&ext, None));
        for bad_syntax in [
            "",
            "docling:0",
            "docling:99999",
            "docling:abc",
            "user@docling:8031",
            "docling/foo",
        ] {
            let h = parsed(&format!(
                "GET /health HTTP/1.1\r\nHost: {bad_syntax}\r\n\r\n"
            ))
            .unwrap_or_else(|()| unreachable!("valid headers"));
            assert!(
                !host_allowed(&h, None),
                "expected syntax reject when unset: {bad_syntax}"
            );
        }
        let missing = parsed("GET /health HTTP/1.0\r\n\r\n")
            .unwrap_or_else(|()| unreachable!("valid headers"));
        assert!(!host_allowed(&missing, None));
        let dup = parsed("GET /health HTTP/1.1\r\nHost: docling\r\nHost: evil.example\r\n\r\n")
            .unwrap_or_else(|()| unreachable!("valid headers"));
        assert!(!host_allowed(&dup, None));

        // When configured, enforce the parsed allow-list strictly (including bare IPv6 `::1`).
        let hosts = parse_allowed_hosts(Some(
            "docling,localhost,127.0.0.1,::1, pi5.lan, 192.168.1.50 , [fd00::1]".into(),
        ))
        .unwrap_or_else(|e| unreachable!("{e}"))
        .unwrap_or_else(|| unreachable!("expected Some hosts"));
        for ok in [
            "docling",
            "DOCLING:8031",
            "localhost",
            "localhost:8031",
            "127.0.0.1:8031",
            "[::1]",
            "[::1]:8031",
            "pi5.lan:8031",
            "192.168.1.50:8031",
            "[fd00::1]:8031",
        ] {
            let h = parsed(&format!("GET /health HTTP/1.1\r\nHost: {ok}\r\n\r\n"))
                .unwrap_or_else(|()| unreachable!("valid headers"));
            assert!(host_allowed(&h, Some(&hosts)), "expected allowed: {ok}");
        }
        for bad in [
            "evil.example",
            "evil.example:8031",
            "10.250.0.133:18031",
            "docling.evil.example:8031",
            "127.0.0.1.nip.io:8031",
            "docling:0",
            "docling:99999",
            "docling:abc",
            "user@docling:8031",
            "docling/foo",
            "",
        ] {
            let h = parsed(&format!("GET /health HTTP/1.1\r\nHost: {bad}\r\n\r\n"))
                .unwrap_or_else(|()| unreachable!("valid headers"));
            assert!(!host_allowed(&h, Some(&hosts)), "expected rejected: {bad}");
        }
        assert!(!host_allowed(&missing, Some(&hosts)));
        assert!(!host_allowed(&dup, Some(&hosts)));

        let dup_auth = parsed("POST /extract HTTP/1.1\r\nHost: docling\r\nAuthorization: Bearer synthetic-docling-secret-42\r\nAuthorization: Bearer other\r\n\r\n")
            .unwrap_or_else(|()| unreachable!("valid headers"));
        assert!(!bearer_authorized(&dup_auth, &secret));
        let good_auth = parsed("POST /extract HTTP/1.1\r\nHost: docling\r\nAuthorization: Bearer synthetic-docling-secret-42\r\n\r\n")
            .unwrap_or_else(|()| unreachable!("valid headers"));
        assert!(bearer_authorized(&good_auth, &secret));
        let wrong_scheme = parsed("POST /extract HTTP/1.1\r\nHost: docling\r\nAuthorization: Basic synthetic-docling-secret-42\r\n\r\n")
            .unwrap_or_else(|()| unreachable!("valid headers"));
        assert!(!bearer_authorized(&wrong_scheme, &secret));
    }

    #[tokio::test]
    async fn http_enforces_host_allowlist_bearer_auth_and_sanitized_415() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| unreachable!("{e}"));
        let port = listener
            .local_addr()
            .unwrap_or_else(|e| unreachable!("{e}"))
            .port();
        let mut config = Config::production(std::env::temp_dir());
        config.api_key =
            Some(Secret::new("synthetic-secret-token-99").unwrap_or_else(|e| unreachable!("{e}")));
        config.allowed_hosts = parse_allowed_hosts(Some("docling,localhost,127.0.0.1,::1".into()))
            .unwrap_or_else(|e| unreachable!("{e}"));
        let server = tokio::spawn(serve(listener, config));

        let send = |raw: String| async move {
            let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap_or_else(|e| unreachable!("{e}"));
            socket
                .write_all(raw.as_bytes())
                .await
                .unwrap_or_else(|e| unreachable!("{e}"));
            let mut reply = Vec::new();
            let _ = socket.read_to_end(&mut reply).await;
            String::from_utf8_lossy(&reply).into_owned()
        };

        let bad_host_health =
            send("GET /health HTTP/1.1\r\nHost: evil.example:8031\r\n\r\n".into()).await;
        assert!(
            bad_host_health.starts_with("HTTP/1.0 403 Forbidden\r\n"),
            "{bad_host_health}"
        );
        assert!(!bad_host_health.contains("evil.example"));

        let missing_host = send(
            "POST /extract HTTP/1.0\r\nAuthorization: Bearer synthetic-secret-token-99\r\n\r\n"
                .into(),
        )
        .await;
        assert!(
            missing_host.starts_with("HTTP/1.0 403 Forbidden\r\n"),
            "{missing_host}"
        );

        let health_ok = send("GET /health HTTP/1.1\r\nHost: 127.0.0.1:8031\r\n\r\n".into()).await;
        assert!(health_ok.starts_with("HTTP/1.0 200 OK\r\n"), "{health_ok}");

        let ipv6_ok = send("GET /health HTTP/1.1\r\nHost: [::1]:8031\r\n\r\n".into()).await;
        assert!(ipv6_ok.starts_with("HTTP/1.0 200 OK\r\n"), "{ipv6_ok}");

        let no_auth = send("POST /extract HTTP/1.1\r\nHost: docling:8031\r\nX-Document-Name: a.zip\r\nContent-Length: 1\r\n\r\nx".into()).await;
        assert!(
            no_auth.starts_with("HTTP/1.0 401 Unauthorized\r\n"),
            "{no_auth}"
        );
        assert!(
            no_auth.contains("WWW-Authenticate: Bearer\r\n"),
            "{no_auth}"
        );
        assert!(!no_auth.contains("synthetic-secret-token-99"));

        let bad_auth = send("POST /extract HTTP/1.1\r\nHost: docling:8031\r\nAuthorization: Bearer wrong-token\r\nX-Document-Name: a.zip\r\nContent-Length: 1\r\n\r\nx".into()).await;
        assert!(
            bad_auth.starts_with("HTTP/1.0 401 Unauthorized\r\n"),
            "{bad_auth}"
        );
        assert!(!bad_auth.contains("wrong-token"));
        assert!(!bad_auth.contains("synthetic-secret-token-99"));

        let bad_ext = send("POST /extract HTTP/1.1\r\nHost: docling:8031\r\nAuthorization: Bearer synthetic-secret-token-99\r\nX-Document-Name: a.<script>alert(1)<script>\r\nContent-Length: 1\r\n\r\nx".into()).await;
        assert!(
            bad_ext.starts_with("HTTP/1.0 415 Unsupported Media Type\r\n"),
            "{bad_ext}"
        );
        assert!(
            bad_ext.ends_with(r#"{"error":"This worker cannot read this file format."}"#),
            "{bad_ext}"
        );
        assert!(!bad_ext.contains("<script>"));

        let overlong_ext = send(format!("POST /extract HTTP/1.1\r\nHost: docling:8031\r\nAuthorization: Bearer synthetic-secret-token-99\r\nX-Document-Name: a.{}\r\nContent-Length: 1\r\n\r\nx", "z".repeat(17))).await;
        assert!(
            overlong_ext.starts_with("HTTP/1.0 415 Unsupported Media Type\r\n"),
            "{overlong_ext}"
        );
        assert!(
            overlong_ext.ends_with(r#"{"error":"This worker cannot read this file format."}"#),
            "{overlong_ext}"
        );

        let clean_ext = send("POST /extract HTTP/1.1\r\nHost: docling:8031\r\nAuthorization: Bearer synthetic-secret-token-99\r\nX-Document-Name: a.zip\r\nContent-Length: 1\r\n\r\nx".into()).await;
        assert!(
            clean_ext.starts_with("HTTP/1.0 415 Unsupported Media Type\r\n"),
            "{clean_ext}"
        );
        assert!(
            clean_ext.ends_with(r#"{"error":"This worker cannot read .zip."}"#),
            "{clean_ext}"
        );

        server.abort();
    }

    #[tokio::test]
    async fn http_allows_valid_external_host_when_allowlist_unset_and_rejects_bad_host() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| unreachable!("{e}"));
        let port = listener
            .local_addr()
            .unwrap_or_else(|e| unreachable!("{e}"))
            .port();
        let config = Config::production(std::env::temp_dir());
        assert!(config.allowed_hosts.is_none());
        let server = tokio::spawn(serve(listener, config));

        let send = |raw: String| async move {
            let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap_or_else(|e| unreachable!("{e}"));
            socket
                .write_all(raw.as_bytes())
                .await
                .unwrap_or_else(|e| unreachable!("{e}"));
            let mut reply = Vec::new();
            let _ = socket.read_to_end(&mut reply).await;
            String::from_utf8_lossy(&reply).into_owned()
        };

        let remote_ok =
            send("GET /health HTTP/1.1\r\nHost: 10.250.0.133:18031\r\n\r\n".into()).await;
        assert!(remote_ok.starts_with("HTTP/1.0 200 OK\r\n"), "{remote_ok}");

        for bad in [
            "GET /health HTTP/1.0\r\n\r\n",
            "GET /health HTTP/1.1\r\nHost: \r\n\r\n",
            "GET /health HTTP/1.1\r\nHost: 10.250.0.133:18031\r\nHost: 127.0.0.1:8031\r\n\r\n",
            "GET /health HTTP/1.1\r\nHost: bad/host:18031\r\n\r\n",
        ] {
            let reply = send(bad.into()).await;
            assert!(
                reply.starts_with("HTTP/1.0 403 Forbidden\r\n"),
                "case {bad:?}: {reply}"
            );
        }

        server.abort();
    }
}

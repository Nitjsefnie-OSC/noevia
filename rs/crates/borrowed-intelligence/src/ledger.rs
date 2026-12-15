//! The grant ledger: single-use consumption and revocation, durable and atomic.
//!
//! Mirrors `egress::Ledger` (a dropped grant can never come back until its `exp`) with the rules
//! BORROWED-INTELLIGENCE.md adds: a `once` grant is consumed by the send it authorises (a retry or
//! a fallback needs its own grant), and revocation blocks every later transfer.
//!
//! **Durability.** With a [`Persist`] sink ([`Ledger::open`]), every [`Ledger::consume`] and
//! [`Ledger::revoke`] writes the new state *inside the same critical section*, before it returns.
//! A write failure is an error: `consume` undoes its change and the send is refused, so a crash
//! after a send can never reopen a consumed nonce, and a revoke is on disk before it returns. A
//! revocation whose write failed still holds in memory (the safe side) and reports the error.
//!
//! **One owner per file.** Whole snapshots are written, last writer wins, so two live ledgers over
//! one file would double-spend a `once` grant and lose revocations. [`Ledger::open`] therefore takes
//! the sink's exclusive lock ([`Persist::acquire`]; for [`FileStore`] an exclusive `flock` on the
//! ledger's directory, by its real path, so there is no lock file to delete) and holds it until the
//! ledger is dropped. A second open of the same file, from this process or another, is refused, and
//! so is a ledger file that is a symlink or has a second hard link (a second name could sit in
//! another directory, with its own lock). **One ledger per directory.** A host with several
//! workers must give the ledger to one of them.
//!
//! **The send gate.** A sender holds `Ledger::send_gate` (shared) from its last revocation check
//! until its bytes are written; [`Ledger::revoke`] takes the same gate exclusively. So a revocation
//! either happens before the sender's check, which then refuses, or waits for the write to finish
//! and applies to the next send. There is no window in which a revoked grant's bytes start after
//! the revoke has returned. Delivered bytes cannot be recalled, as the design says.
//!
//! **Time.** The ledger keeps a high-water mark of the `now` of every send it admitted and judges
//! expiry and pruning by `max(now, mark)`, so a clock that steps backwards cannot resurrect an
//! expired grant or forget a consumed nonce early. A refused call does not move the mark, and a
//! revocation never does: one wild reading cannot brick the ledger, in memory or on disk.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock, RwLockReadGuard};

use serde_json::{json, Value};

use crate::grant::{BorrowGrant, Usage, MAX_CLOCK_SKEW_MS, MAX_LIFETIME_MS};

/// Where the ledger writes itself. `store` must be durable when it returns `Ok`.
pub trait Persist: Send + Sync {
    /// The saved state, or `None` when nothing was saved yet. A state that exists but cannot be
    /// read is an error, never `None`.
    fn load(&self) -> Result<Option<String>, String>;
    fn store(&self, snapshot: &str) -> Result<(), String>;
    /// Takes exclusive ownership of the saved state; [`Ledger::open`] calls it first and keeps the
    /// returned guard for the ledger's lifetime. It must fail, not wait, when another owner holds
    /// the state. There is no default: a sink that cannot be shared says so by returning
    /// `Ok(Box::new(()))` itself, so a host's own sink never gets a silent "no exclusivity".
    fn acquire(&self) -> Result<Box<dyn Send + Sync>, String>;
}

/// A file store: write a temp file next to the target (mode 0600, created fresh, never through an
/// existing file or symlink), fsync it, rename over the target, fsync the directory. Exclusive
/// ownership is an `flock` on the ledger's directory (see [`Persist::acquire`]): **one ledger per
/// directory**.
///
/// The directory is resolved to its real path **once**, at the first use, and that path serves the
/// lock, every read and every write. A symlink in the configured path that is repointed later (a
/// blue/green deploy flipping `current`) cannot move an open ledger into another directory, where
/// a second owner could lock it. Keep the ledger in a directory that does not change between
/// releases; a new process that opens the repointed path gets the new directory's own ledger.
#[derive(Debug, Clone)]
pub struct FileStore {
    path: PathBuf,
    /// The real directory, resolved once and shared by clones.
    real: Arc<OnceLock<PathBuf>>,
    /// The identity of the directory the lock is on, so a replaced directory is noticed.
    #[cfg(unix)]
    locked: Arc<Mutex<Option<(u64, u64)>>>,
}

impl FileStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            real: Arc::new(OnceLock::new()),
            #[cfg(unix)]
            locked: Arc::new(Mutex::new(None)),
        }
    }

    fn file_name(&self) -> Result<&std::ffi::OsStr, String> {
        self.path
            .file_name()
            .ok_or_else(|| "ledger path has no file name".to_owned())
    }

    /// The ledger directory's real path, resolved on the first call and never again.
    fn real_dir(&self) -> Result<&PathBuf, String> {
        if let Some(d) = self.real.get() {
            return Ok(d);
        }
        let dir = match self.path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d,
            _ => std::path::Path::new("."),
        };
        let real = std::fs::canonicalize(dir)
            .map_err(|e| format!("ledger directory unavailable: {}", e.kind()))?;
        Ok(self.real.get_or_init(|| real))
    }

    /// The ledger file inside the resolved directory.
    fn file(&self) -> Result<PathBuf, String> {
        Ok(self.real_dir()?.join(self.file_name()?))
    }

    /// The directory the lock is on must still be the directory this store writes into.
    #[cfg(unix)]
    fn check_dir(&self, dir: &std::path::Path) -> Result<(), String> {
        use std::os::unix::fs::MetadataExt;
        let guard = self.locked.lock().unwrap_or_else(|e| e.into_inner());
        let Some((dev, ino)) = *guard else {
            return Ok(());
        };
        let m = std::fs::metadata(dir)
            .map_err(|e| format!("ledger directory unavailable: {}", e.kind()))?;
        if m.dev() != dev || m.ino() != ino {
            return Err("ledger directory was replaced".into());
        }
        Ok(())
    }
}

impl Persist for FileStore {
    fn acquire(&self) -> Result<Box<dyn Send + Sync>, String> {
        let err = |what: &str, e: std::io::Error| format!("{what}: {}", e.kind());
        let name = self.file_name()?.to_owned();
        // The lock is on the directory's real path, so `./x`, `a/../x` and a symlinked directory
        // all reach the same lock, and there is no lock file for anyone to delete.
        let dir = self.real_dir()?.clone();
        let dm = std::fs::metadata(&dir).map_err(|e| err("ledger directory unavailable", e))?;
        if dm.permissions().readonly() {
            return Err("ledger directory is read-only".into());
        }
        // The ledger file must be a plain file with one name. A symlink or a hard link from
        // another directory would give the same state a second name, hence a second lock.
        match std::fs::symlink_metadata(dir.join(&name)) {
            Ok(m) => {
                if !m.is_file() {
                    return Err("ledger path is not a plain file (symlink or other)".into());
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if m.nlink() > 1 {
                        return Err("ledger file has more than one name".into());
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(err("ledger file unavailable", e)),
        }
        let f = std::fs::File::open(&dir).map_err(|e| err("ledger directory unavailable", e))?;
        f.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => "ledger file is already open elsewhere".to_owned(),
            std::fs::TryLockError::Error(e) => err("ledger lock failed", e),
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let m = f
                .metadata()
                .map_err(|e| err("ledger directory unavailable", e))?;
            *self.locked.lock().unwrap_or_else(|e| e.into_inner()) = Some((m.dev(), m.ino()));
        }
        // The OS drops the lock when the file closes, so the ledger holding this box is the lock.
        Ok(Box::new(f))
    }

    fn load(&self) -> Result<Option<String>, String> {
        match std::fs::read_to_string(self.file()?) {
            Ok(t) => Ok(Some(t)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("ledger file unreadable: {}", e.kind())),
        }
    }

    fn store(&self, snapshot: &str) -> Result<(), String> {
        use std::io::Write;
        let err = |e: std::io::Error| format!("ledger write failed: {}", e.kind());
        let dir = self.real_dir()?;
        #[cfg(unix)]
        self.check_dir(dir)?;
        let target = dir.join(self.file_name()?);
        let mut tmp = target.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        // The temp name is predictable, so whatever sits there (a stale file from a crash, or a
        // planted symlink) is removed, not opened: `remove_file` unlinks a symlink itself, and
        // `create_new` (O_EXCL) never follows one.
        match std::fs::remove_file(&tmp) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(err(e)),
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp).map_err(err)?;
        f.write_all(snapshot.as_bytes()).map_err(err)?;
        f.sync_all().map_err(err)?;
        drop(f);
        std::fs::rename(&tmp, &target).map_err(err)?;
        std::fs::File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(err)?;
        Ok(())
    }
}

/// What a revocation covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// Revoke-all.
    All,
    /// A company: every model behind this provider.
    Provider(String),
    /// Everything served through this intermediary.
    Intermediary(String),
    /// One model of one provider.
    Model { provider: String, model: String },
    /// One grant, by nonce, whatever its `iat`.
    Nonce(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Revocation {
    scope: Scope,
    /// The time of the revocation.
    at: u64,
    /// Kept until this time, never pruned earlier. At least `at + skew + lifetime`, which outlives
    /// every grant minted by [`crate::mint`] (it refuses an `iat` later than its `now + skew`); a
    /// revocation made from the grant ([`Ledger::revoke_grant`]) also outlives that grant's `exp`.
    until: u64,
}

/// `at + skew + lifetime`: past it no grant minted before `at` can still be alive.
fn default_until(at: u64) -> u64 {
    at.saturating_add(MAX_CLOCK_SKEW_MS)
        .saturating_add(MAX_LIFETIME_MS)
}

impl Revocation {
    /// A nonce revocation kills that grant outright. The other scopes kill every grant in scope
    /// with `iat <= at + MAX_CLOCK_SKEW_MS`: a grant minted before the revoke may carry an `iat`
    /// up to the skew in the future (`grant::verify` accepts that), and it must not escape. The
    /// price is that a *new* grant for the revoked scope needs `iat > at + MAX_CLOCK_SKEW_MS`
    /// (see [`Ledger::grants_allowed_after`]).
    fn covers(&self, g: &BorrowGrant) -> bool {
        let in_scope = match &self.scope {
            Scope::Nonce(n) => return *n == g.nonce,
            Scope::All => true,
            Scope::Provider(p) => *p == g.provider,
            Scope::Intermediary(v) => *v == g.intermediary,
            Scope::Model { provider, model } => *provider == g.provider && *model == g.model,
        };
        in_scope && g.iat <= self.at.saturating_add(MAX_CLOCK_SKEW_MS)
    }

    fn dead_after(&self) -> u64 {
        self.until
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerError {
    Revoked,
    /// A `once` grant that was already consumed.
    Replayed,
    Expired,
    /// The state could not be made durable; nothing was sent or consumed.
    Persist,
}

impl LedgerError {
    pub fn reason(self) -> &'static str {
        match self {
            LedgerError::Revoked => "grant was revoked",
            LedgerError::Replayed => "one-use grant was already consumed",
            LedgerError::Expired => "grant has expired",
            LedgerError::Persist => "ledger could not be made durable",
        }
    }
}

#[derive(Debug, Default, Clone)]
struct State {
    /// `once` nonces consumed -> the grant's `exp` (kept until then, so a replay stays refused).
    consumed: HashMap<String, u64>,
    revocations: Vec<Revocation>,
    /// nonce -> time of last successful use, for "last use" in the permission list.
    last_use: HashMap<String, u64>,
    /// The latest time seen.
    mark: u64,
}

impl State {
    fn prune(&mut self, now: u64) {
        self.consumed.retain(|_, exp| *exp > now);
        self.revocations.retain(|r| r.dead_after() > now);
    }

    fn snapshot(&self) -> String {
        let mut consumed: Vec<_> = self.consumed.iter().collect();
        consumed.sort();
        let mut last: Vec<_> = self.last_use.iter().collect();
        last.sort();
        let revs: Vec<Value> = self
            .revocations
            .iter()
            .map(|r| {
                let scope = match &r.scope {
                    Scope::All => json!({"k":"all"}),
                    Scope::Provider(p) => json!({"k":"provider","provider":p}),
                    Scope::Intermediary(v) => json!({"k":"intermediary","via":v}),
                    Scope::Model { provider, model } => {
                        json!({"k":"model","provider":provider,"model":model})
                    }
                    Scope::Nonce(n) => json!({"k":"nonce","nonce":n}),
                };
                json!({"scope":scope,"at":r.at,"until":r.until})
            })
            .collect();
        json!({
            "v": 2,
            "mark": self.mark,
            "consumed": consumed.iter().map(|(n, e)| json!([n, e])).collect::<Vec<_>>(),
            "last_use": last.iter().map(|(n, t)| json!([n, t])).collect::<Vec<_>>(),
            "revocations": revs,
        })
        .to_string()
    }

    fn parse(text: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(text).map_err(|_| "ledger snapshot is not JSON")?;
        if v.get("v").and_then(Value::as_u64) != Some(2) {
            return Err("ledger snapshot version is not supported".into());
        }
        let bad = || "ledger snapshot is malformed".to_string();
        let mut st = State {
            mark: v.get("mark").and_then(Value::as_u64).ok_or_else(bad)?,
            ..State::default()
        };
        let pairs = |key: &str| -> Result<Vec<(String, u64)>, String> {
            v.get(key)
                .and_then(Value::as_array)
                .ok_or_else(bad)?
                .iter()
                .map(|row| {
                    let pair = row.as_array().ok_or_else(bad)?;
                    let n = pair.first().and_then(Value::as_str).ok_or_else(bad)?;
                    let t = pair.get(1).and_then(Value::as_u64).ok_or_else(bad)?;
                    Ok((n.to_owned(), t))
                })
                .collect()
        };
        st.consumed = pairs("consumed")?.into_iter().collect();
        st.last_use = pairs("last_use")?.into_iter().collect();
        for row in v
            .get("revocations")
            .and_then(Value::as_array)
            .ok_or_else(bad)?
        {
            let at = row.get("at").and_then(Value::as_u64).ok_or_else(bad)?;
            // Saved before `until` existed: the same bound it was pruned by then.
            let until = match row.get("until") {
                None => default_until(at),
                Some(u) => u.as_u64().ok_or_else(bad)?.max(default_until(at)),
            };
            let sc = row.get("scope").ok_or_else(bad)?;
            let field = |k: &str| {
                sc.get(k)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .ok_or_else(bad)
            };
            let scope = match sc.get("k").and_then(Value::as_str).ok_or_else(bad)? {
                "all" => Scope::All,
                "provider" => Scope::Provider(field("provider")?),
                "intermediary" => Scope::Intermediary(field("via")?),
                "model" => Scope::Model {
                    provider: field("provider")?,
                    model: field("model")?,
                },
                "nonce" => Scope::Nonce(field("nonce")?),
                _ => return Err(bad()),
            };
            st.revocations.push(Revocation { scope, at, until });
        }
        Ok(st)
    }
}

pub struct Ledger {
    gate: RwLock<()>,
    state: Mutex<State>,
    sink: Option<Arc<dyn Persist>>,
    /// The sink's exclusive ownership, held until the ledger drops.
    _owner: Option<Box<dyn Send + Sync>>,
}

impl std::fmt::Debug for Ledger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ledger(..)")
    }
}

impl Default for Ledger {
    fn default() -> Self {
        Self::new()
    }
}

impl Ledger {
    /// A ledger with no sink: nothing survives the process. Tests and the mock only; a host that
    /// enables the feature must use [`Ledger::open`].
    pub fn new() -> Self {
        Self {
            gate: RwLock::new(()),
            state: Mutex::new(State::default()),
            sink: None,
            _owner: None,
        }
    }

    /// A durable ledger over `sink`, restored from what it holds. It takes the sink's exclusive
    /// lock first and keeps it until it is dropped: a second `open` of the same state fails (see
    /// the module notes). Unreadable saved state is an error: the caller must not start empty and
    /// so forget a revocation.
    pub fn open(sink: Arc<dyn Persist>) -> Result<Self, String> {
        let owner = sink.acquire()?;
        let state = match sink.load()? {
            Some(text) => State::parse(&text)?,
            None => State::default(),
        };
        Ok(Self {
            gate: RwLock::new(()),
            state: Mutex::new(state),
            sink: Some(sink),
            _owner: Some(owner),
        })
    }

    /// An in-memory ledger rebuilt from [`Ledger::snapshot`]. Test-only: it has no sink, so a host
    /// that used it would lose durability without noticing.
    #[cfg(any(test, feature = "testing"))]
    pub fn restore(text: &str) -> Result<Self, String> {
        Ok(Self {
            gate: RwLock::new(()),
            state: Mutex::new(State::parse(text)?),
            sink: None,
            _owner: None,
        })
    }

    /// A poisoned lock is still used: the state is plain data, and refusing to answer would fail
    /// open at the call sites that treat "no answer" as "go on".
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Held by a sender from its last revocation check until its bytes are written.
    pub(crate) fn send_gate(&self) -> RwLockReadGuard<'_, ()> {
        self.gate.read().unwrap_or_else(|e| e.into_inner())
    }

    fn persist(&self, st: &State) -> Result<(), LedgerError> {
        match &self.sink {
            Some(sink) => sink.store(&st.snapshot()).map_err(|_| LedgerError::Persist),
            None => Ok(()),
        }
    }

    /// Records a revocation. Waits for sends that are writing right now (the gate), so on return
    /// nothing under this revocation is mid-flight and every later send sees it. It is durable
    /// before it returns `Ok`; on a write failure it still applies in memory and returns
    /// `Err(Persist)`.
    ///
    /// A revocation never moves the clock high-water mark. Its `at` is `max(now, mark)`: a time
    /// ahead of the real one only widens what it covers (it fails closed), whereas moving the mark
    /// would make every fresh grant read as expired, and the mark is saved.
    pub fn revoke(&self, scope: Scope, now_ms: u64) -> Result<(), LedgerError> {
        let _gate = self.gate.write().unwrap_or_else(|e| e.into_inner());
        let mut st = self.lock();
        let now = now_ms.max(st.mark);
        st.revocations.push(Revocation {
            scope,
            at: now,
            until: default_until(now),
        });
        self.persist(&st)
    }

    /// Revokes one grant by its nonce, from the grant itself, so the revocation is kept until the
    /// grant's own `exp` and never pruned while the grant could still verify. Prefer it to
    /// `revoke(Scope::Nonce(..))`, which only knows the nonce and so keeps the revocation for
    /// `at + skew + lifetime` (enough for every grant [`crate::mint`] issues).
    pub fn revoke_grant(&self, g: &BorrowGrant, now_ms: u64) -> Result<(), LedgerError> {
        let _gate = self.gate.write().unwrap_or_else(|e| e.into_inner());
        let mut st = self.lock();
        let now = now_ms.max(st.mark);
        st.revocations.push(Revocation {
            scope: Scope::Nonce(g.nonce.clone()),
            at: now,
            until: default_until(now).max(g.exp),
        });
        self.persist(&st)
    }

    /// Whether a revocation covers this grant right now. Read-only.
    pub fn is_revoked(&self, g: &BorrowGrant) -> bool {
        self.lock().revocations.iter().any(|r| r.covers(g))
    }

    /// The earliest `iat` a new grant for this provider and intermediary can carry and not be
    /// caught by a standing revocation (revoke time plus the clock skew, plus one).
    pub fn grants_allowed_after(&self, provider: &str, intermediary: &str, model: &str) -> u64 {
        let probe = |iat: u64| BorrowGrant {
            account: String::new(),
            provider: provider.to_owned(),
            intermediary: intermediary.to_owned(),
            model: model.to_owned(),
            endpoint: String::new(),
            purpose: String::new(),
            project: String::new(),
            categories: Vec::new(),
            usage: Usage::Window,
            iat,
            exp: iat,
            nonce: String::new(),
        };
        let st = self.lock();
        st.revocations
            .iter()
            .filter(|r| !matches!(r.scope, Scope::Nonce(_)) && r.covers(&probe(0)))
            .map(|r| r.at.saturating_add(MAX_CLOCK_SKEW_MS).saturating_add(1))
            .max()
            .unwrap_or(0)
    }

    /// Non-consuming look: revoked, expired, or an already-consumed `once` grant. Lets the caller
    /// refuse before it opens a connection; [`Ledger::consume`] is the authority.
    pub fn check(&self, g: &BorrowGrant, now_ms: u64) -> Result<(), LedgerError> {
        let st = self.lock();
        let now = now_ms.max(st.mark);
        if st.revocations.iter().any(|r| r.covers(g)) {
            return Err(LedgerError::Revoked);
        }
        if now >= g.exp {
            return Err(LedgerError::Expired);
        }
        if g.usage == Usage::Once && st.consumed.get(&g.nonce).is_some_and(|exp| *exp > now) {
            return Err(LedgerError::Replayed);
        }
        Ok(())
    }

    /// Admits one send under `g`: not revoked, not expired, and (for `once`) not yet consumed,
    /// then records the use durably. Check, record and write are one step under the lock, so two
    /// racing requests with one `once` grant cannot both pass, and a use that could not be made
    /// durable is undone and refused.
    pub fn consume(&self, g: &BorrowGrant, now_ms: u64) -> Result<(), LedgerError> {
        let mut st = self.lock();
        let now = now_ms.max(st.mark);
        if st.revocations.iter().any(|r| r.covers(g)) {
            return Err(LedgerError::Revoked);
        }
        if now >= g.exp {
            return Err(LedgerError::Expired);
        }
        if g.usage == Usage::Once && st.consumed.contains_key(&g.nonce) {
            return Err(LedgerError::Replayed);
        }
        // Only an admitted send moves the high-water mark and prunes. A refused call, with a
        // reading that is years ahead, must not drag the mark forward (every fresh grant would
        // then read as expired, and the mark is saved) or prune records that are still live. An
        // admitted send had `now < exp <= mint time + skew + lifetime`, so the mark can run ahead
        // of the real clock by about a day at most.
        st.mark = now;
        st.prune(now);
        let prev_use = st.last_use.insert(g.nonce.clone(), now);
        if g.usage == Usage::Once {
            st.consumed.insert(g.nonce.clone(), g.exp);
        }
        if let Err(e) = self.persist(&st) {
            if g.usage == Usage::Once {
                st.consumed.remove(&g.nonce);
            }
            match prev_use {
                Some(t) => st.last_use.insert(g.nonce.clone(), t),
                None => st.last_use.remove(&g.nonce),
            };
            return Err(e);
        }
        Ok(())
    }

    /// When `nonce` was last used, for the permission list.
    pub fn last_use(&self, nonce: &str) -> Option<u64> {
        self.lock().last_use.get(nonce).copied()
    }

    /// The state as saved: consumed nonces, revocations, last uses. No payloads, no tokens.
    pub fn snapshot(&self) -> String {
        self.lock().snapshot()
    }
}
